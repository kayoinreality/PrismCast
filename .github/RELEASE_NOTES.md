# PrismCast Studio v3.3.1 — Correção crítica de inicialização no Windows & resiliência GPU (Windows & Linux)

### Correções críticas de inicialização no Windows
- **Fim das falhas silenciosas ao abrir (`startup.log` + alerta nativo):**
  - Instala `panic` hook global e grava o passo a passo da inicialização em `%LOCALAPPDATA%\PrismCast\startup.log` (Linux: `~/.local/share/PrismCast/startup.log`).
  - Se a interface não conseguir iniciar em algum driver ou máquina, exibe uma janela nativa (`MessageBoxW`) com o erro exato e o caminho do log em vez de fechar sem aviso.
- **Inicialização `wgpu 30` segura para Windows 10/11:**
  - Remove o backend `GL/WGL` do padrão no Windows, eliminando crashes silenciosos (`0xC0000005`) causados pelo driver OpenGL `atio6axx.dll` em GPUs AMD e notebooks híbridos (APU AMD + NVIDIA).
  - Força `Dx12Compiler::Fxc` por padrão quando `WGPU_DX12_COMPILER` não está definido, corrigindo o erro fatal do `wgpu 30` quando existe `dxcompiler.dll` no sistema sem `dxil.dll` pareado.
  - Adiciona fallback automático em cascata na abertura da janela: **DirectX 12 (GPU → WARP software)** → **Vulkan** → **OpenGL (`glow`)**, com limites de dispositivo adaptados ao hardware real.
- **Proteção contra panics de shader/GPU e desfoque real resiliente:**
  - Registra `device.on_uncaptured_error` na interface e no compositor, além de `push_error_scope` (Validation + Internal) ao compilar shaders WGSL.
  - O desfoque real em GPU (`egui-prismglass` `blur-wgpu`) agora é desativado automaticamente em adaptadores software/GL (ou via `PRISMCAST_NO_REAL_BLUR=1`) e degrada de forma segura para o vidro Layered caso o driver reporte erro.
- **Abertura imediata da janela sem disputa na thread principal:**
  - A inicialização de DXGI Desktop Duplication e do compositor `wgpu` agora ocorre em background (`spawn_blocking` com `catch_unwind`) após a janela principal nascer.
  - Instala o `CryptoProvider` padrão do `rustls` no início do processo.
- **Manifesto Windows (`RT_MANIFEST`) restaurado:**
  - Embute manifesto oficial de compatibilidade Windows 10/11, `PerMonitorV2` DPI awareness, `asInvoker` e `longPathAware` no executável via `build.rs`.

### Diagnóstico e variáveis de ambiente opcionais
- `PRISMCAST_RENDERER=glow` — força a interface em OpenGL nativo (`egui_glow`).
- `WGPU_BACKEND=vulkan` ou `WGPU_BACKEND=dx12` — escolhe explicitamente o backend `wgpu`.
- `PRISMCAST_NO_REAL_BLUR=1` — inicia com o modo de vidro fallback (sem shader Dual-Kawase).

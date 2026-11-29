# Plugins WASM (ABI v1)

Os plugins do PrismCast são módulos **WebAssembly core** (sem Component Model e sem WASI)
executados pelo runtime `wasmtime` dentro do próprio aplicativo. Um plugin pode oferecer
**filtros de vídeo**, **filtros de áudio** e **fontes**, e pode consultar o motor por comandos e
receber eventos, conforme as permissões que o usuário concede.

Este documento descreve a ABI versão **1** (`apiVersion: 1`).

## Pacote

Um plugin é uma pasta com dois arquivos:

```
meu.plugin/
  plugin.json     manifesto
  plugin.wasm     módulo WebAssembly
  data/           pasta de dados do plugin (criada pelo PrismCast; único caminho de arquivo permitido)
```

As pastas ficam em `<configuração do usuário>/PrismCast/plugins/<id>/`. O `id` do manifesto
precisa ser igual ao nome da pasta. Também é possível instalar um pacote `.zip` ou `.pcplugin`
(com a pasta do plugin no topo ou os arquivos na raiz). Links simbólicos são recusados.

### `plugin.json`

```json
{
  "id": "cor.inverte",
  "name": "Inverter cores",
  "version": "1.0.0",
  "author": "Seu nome",
  "description": "Inverte as cores de uma fonte.",
  "apiVersion": 1,
  "permissions": ["frames"],
  "provides": {
    "videoFilters": [
      { "kind": "invert", "name": "Inverter", "params": { "fields": [] } }
    ],
    "audioFilters": [],
    "sources": []
  },
  "settingsSchema": {
    "fields": [
      { "key": "intensidade", "label": "Intensidade", "type": "number", "default": 1, "min": 0, "max": 1 },
      { "key": "cor", "label": "Cor", "type": "color", "default": "#FFFFFF" },
      { "key": "ativo", "label": "Ativo", "type": "boolean", "default": true },
      { "key": "modo", "label": "Modo", "type": "enum", "default": "a",
        "options": [ { "value": "a", "label": "A" }, { "value": "b", "label": "B" } ] },
      { "key": "rotulo", "label": "Rótulo", "type": "string", "default": "" }
    ]
  }
}
```

Regras do manifesto:

| Campo | Regra |
|---|---|
| `id` | 2 a 64 caracteres: letras minúsculas, dígitos, `.`, `_`, `-`; começa com letra ou dígito. |
| `name` | até 80 caracteres. |
| `version` | até 32 caracteres. |
| `apiVersion` | deve ser `1`. |
| `permissions` | conjunto de `frames`, `audio`, `commands`, `events`, sem repetição. |
| `provides.videoFilters` / `provides.sources` | exigem `frames`. |
| `provides.audioFilters` | exige `audio`. |
| `kind` | 1 a 40 caracteres (`a-z`, `0-9`, `_`, `-`), único dentro do grupo. |
| `settingsSchema` | `{ "fields": [...] }`; tipos `number`, `boolean`, `string`, `enum` (com `options`) e `color` (`#RRGGBB`). |

Os `params` de cada filtro ou fonte usam o mesmo formato de `settingsSchema`.

## Permissões

| Permissão | Concede |
|---|---|
| `frames` | filtros de vídeo e fontes (`pc_video_filter`, `pc_source_render`). |
| `audio` | filtros de áudio (`pc_audio_filter`) no mixer. |
| `commands` | import `prismcast.call` (ver abaixo). |
| `events` | `pc_on_event` recebe os eventos do motor. |

Ao ativar, o PrismCast lista as permissões pedidas e o usuário as concede; o plugin só inicia se
todas as permissões declaradas forem concedidas. As concessões ficam em
`AppSettings.plugins.plugins[].granted`.

## Exports do módulo

Obrigatórios:

| Export | Assinatura | Descrição |
|---|---|---|
| `memory` | memória linear | Limite de 256 MiB (crescer além disso falha). |
| `pc_api_version` | `() -> i32` | Deve devolver `1`; outro valor é recusado. |
| `pc_alloc` | `(len: i32) -> i32` | Aloca `len` bytes e devolve o ponteiro. |
| `pc_free` | `(ptr: i32, len: i32)` | Libera um bloco alocado por `pc_alloc`. |
| `pc_init` | `(ptr: i32, len: i32) -> i64` | Recebe o JSON de entrada e devolve o JSON de resultado empacotado. |

Opcionais (conforme `provides`):

| Export | Assinatura | Descrição |
|---|---|---|
| `pc_video_filter` | `(frame: i32, w: i32, h: i32, params: i32, params_len: i32) -> i32` | Filtra **in place** um quadro BGRA straight alpha de `w × h × 4` bytes. Devolve `0` em sucesso. |
| `pc_audio_filter` | `(samples: i32, frames: i32, params: i32, params_len: i32) -> i32` | Filtra **in place** `frames` quadros de f32 estéreo intercalado (L, R, L, R…) a 48 kHz. Devolve `0`. |
| `pc_source_render` | `(frame: i32, w: i32, h: i32, time_lo: i32, time_hi: i32) -> i32` | Preenche o quadro BGRA da fonte; `time_*` formam o tempo em ms (`u64`). Devolve `0`. |
| `pc_on_event` | `(ptr: i32, len: i32)` | Recebe um evento JSON (ver "Eventos"). |

Ponteiros e tamanhos são `i32` (endereços de 32 bits da memória linear).

### `pc_init`

Entrada (JSON, escrita por `pc_alloc` no host):

```json
{
  "apiVersion": 1,
  "pluginId": "cor.inverte",
  "host": { "name": "PrismCast", "version": "3.3.1", "os": "linux", "audioSampleRate": 48000, "audioChannels": 2 },
  "permissions": ["frames"],
  "settings": { "intensidade": 0.5 }
}
```

Saída: `{"ok": true}` para aceitar, ou `{"ok": false, "error": "motivo em português"}` para recusar.
O resultado é devolvido como `pack(ptr, len)` (ver abaixo) e o plugin pode liberá-lo com `pc_free`.

Quando os ajustes mudam, o PrismCast reinicia o plugin chamando `pc_init` de novo com os novos
`settings`.

### Empacotamento de `(ptr, len)`

Um `i64` com `ptr << 32 | len` (ambos sem sinal de 32 bits). `ptr = 0, len = 0` representa vazio.

```rust
fn pack(ptr: u32, len: u32) -> i64 { ((ptr as u64) << 32 | len as u64) as i64 }
```

### Quadros de vídeo

Os quadros são BGRA, 8 bits por canal, com alpha **straight** (não pré-multiplicado). O host
copia o quadro para a memória do plugin, chama `pc_video_filter` e copia o resultado de volta.
Os buffers são reaproveitados entre chamadas enquanto o tamanho não muda.

`params` é o JSON de `PluginFilterRef.params` do item (ver "Uso no estúdio").

### Áudio

Blocos de 128 quadros, f32 estéreo intercalado, 48 kHz, em ordem L, R. O filtro roda no loop do
mixer com **orçamento de 2 ms** por bloco. Se estourar:

- o resultado daquele bloco é descartado (o sinal segue seco);
- 50 estouros seguidos desligam o filtro, com aviso na lista de plugins.

Mantenha o trabalho por bloco pequeno: qualquer alocação ou cálculo longo dentro de
`pc_audio_filter` consome o orçamento.

### Fontes

`pc_source_render` é chamado a cada tick do pump de captura com `w × h` definidos pelo item
(padrão 1920 × 1080). Os ajustes chegam em `pc_init`; quando mudam, o plugin é reiniciado com um
novo `pc_init`.

## Imports do host (módulo `prismcast`)

| Import | Assinatura | Descrição |
|---|---|---|
| `log` | `(level: i32, ptr: i32, len: i32)` | Registra uma mensagem UTF-8 no log (`0`/`1` depuração, `2` info, `3` aviso, `4` erro). Até 10 000 mensagens por instância. |
| `call` | `(ptr: i32, len: i32) -> i64` | Executa um comando do motor. Requisição JSON `{"method": "...", "params": {...}}`; resposta JSON empacotada. Exige `commands`. |
| `now_ms` | `() -> i64` | Milissegundos desde a época Unix. |

Qualquer outro import faz o módulo ser recusado na instanciação.

### `call` e a lista de bloqueio

A resposta é `{"ok": true, "result": ...}` ou `{"ok": false, "error": "..."}`.

Recusado sem permissão `commands`, para métodos cujo nome contém um destes termos (sem
diferenciar maiúsculas): `secret`, `key`, `token`, `password`, `senha`, `credential`, `vault`,
`plugin`, `settings`, `config`, `file`, `path`, `shell`, `exec`, `process`, `stream_start`.
Também recusado qualquer texto em `params` que pareça caminho (`/…`, `C:\…`, `..`) fora da pasta
`data/` do plugin.

## Eventos

Com `events`, o PrismCast chama `pc_on_event` com:

```json
{ "event": "stream.started", "payload": { ... } }
```

Os eventos chegam numa fila própria (não bloqueante); se a fila estiver cheia, o evento é
descartado. Mudanças de ajustes não geram evento: o plugin é reiniciado com `pc_init`.

## Limites e isolamento

- **Combustível**: 800 M instruções por quadro de vídeo ou fonte, 4 M por bloco de áudio,
  200 M em `pc_init`.
- **Tempo de parede**: relógio de épocas a cada 10 ms; cerca de 2 s por chamada (20 ms em áudio).
- **Memória**: 256 MiB por instância; 4 instâncias, 4 memórias e 16 tabelas.
- **Tamanho**: `plugin.wasm` até 32 MiB; pacote descompactado até 64 MiB.

Um trap (`unreachable`, acesso inválido), um estouro de combustível, de tempo ou de memória
desativa **só aquele plugin**, que aparece como `erro` com a mensagem. O aplicativo segue normal.

## Uso no estúdio

- **Filtros de vídeo**: `SceneItem.plugin_filters` (lista de `PluginFilterRef`), aplicados depois
  dos filtros embutidos, na mesma cadeia por item.
- **Filtros de áudio**: `AudioChannel.plugin_filters`, aplicados depois da cadeia do canal.
- **Fontes**: `SourceType::PluginSource` com `settings.extra["pluginId"]` e `["sourceKind"]`.

```json
{ "pluginId": "cor.inverte", "kind": "invert", "params": { "intensidade": 0.5 }, "enabled": true }
```

## Comandos do motor (`plugins.*`)

| Método | Parâmetros | Efeito |
|---|---|---|
| `plugins.list` | — | Lista os plugins, o status e a pasta de instalação. |
| `plugins.install` | `path` | Instala de uma pasta, `.zip` ou `.pcplugin`. |
| `plugins.enable` | `id`, `granted`, `settings?` | Ativa com as permissões concedidas. |
| `plugins.disable` | `id` | Desativa (a configuração é mantida). |
| `plugins.remove` | `id` | Desativa, apaga a pasta e a configuração. |
| `plugins.reload` | `id?` | Relê a pasta e reinicia os plugins ativos (ou só um). |
| `plugins.setSettings` | `id`, `settings` | Valida contra `settingsSchema` e reinicia o plugin se estiver ativo. |

## Exemplo mínimo (Rust → WebAssembly)

Um filtro que inverte as cores (`cargo build --release --target wasm32-unknown-unknown`):

```rust
// src/lib.rs
use std::alloc::{alloc, dealloc, Layout};

#[no_mangle]
pub extern "C" fn pc_api_version() -> i32 { 1 }

#[no_mangle]
pub extern "C" fn pc_alloc(len: i32) -> i32 {
    unsafe { alloc(Layout::from_size_align(len as usize, 8).unwrap()) as i32 }
}

#[no_mangle]
pub extern "C" fn pc_free(ptr: i32, len: i32) {
    unsafe { dealloc(ptr as *mut u8, Layout::from_size_align(len as usize, 8).unwrap()) }
}

#[no_mangle]
pub extern "C" fn pc_init(_ptr: i32, _len: i32) -> i64 {
    // Resposta fixa `{"ok":true}` armazenada numa constante estática.
    static OK: &[u8] = br#"{"ok":true}"#;
    ((OK.as_ptr() as u64) << 32 | OK.len() as u64) as i64
}

#[no_mangle]
pub extern "C" fn pc_video_filter(frame: i32, w: i32, h: i32, _p: i32, _pl: i32) -> i32 {
    let n = (w * h * 4) as usize;
    let px = unsafe { std::slice::from_raw_parts_mut(frame as *mut u8, n) };
    for (i, b) in px.iter_mut().enumerate() {
        if i % 4 != 3 {
            *b = 255 - *b;
        }
    }
    0
}
```

`Cargo.toml`: `crate-type = ["cdylib"]`. Em produção, prefira alocar com um bump allocator
próprio ou com `pc_alloc` do seu SDK, e devolva o resultado de `pc_init` num buffer que continue
vivo até o host chamar `pc_free`.

## Testes

Os testes em `src-rust/plugins.rs` (`cargo test plugins::`) usam módulos WAT inline para cobrir:
recusa por versão de API, `pc_init` e manifesto, filtro de vídeo que inverte cores, filtro de
áudio que reduz o ganho, fonte que preenche uma cor, trap isolado, laço infinito contido por
combustível, limite de memória, `call` sem e com permissão, comando na lista de bloqueio, e
instalação de pasta e `.zip`.

# Scripts de automação (Rhai)

O PrismCast roda **scripts de automação** escritos em [Rhai](https://rhai.rs), uma linguagem
embutida em Rust. É a alternativa segura ao "Scripts" do OBS: o script não acessa arquivos,
rede nem processos do sistema. Tudo o que ele faz passa pelas mesmas ações que a interface usa.

## Adicionar um script

Em **Ajustes › SCRIPTS**:

- **Adicionar script…** escolhe um arquivo `.rhai` que você já tem.
- **Novo script a partir de exemplo** grava um dos exemplos abaixo no lugar que você escolher.
- A lista mostra cada script com o estado **ativo** ou **erro**. Use o interruptor para ativar
  ou desativar, **Recarregar** para ler o arquivo de novo (depois de editá-lo) e **Remover**
  para tirá-lo da lista.
- Ao selecionar um script, o **Log do script** mostra as últimas mensagens dele (`log(...)` e
  `print(...)`).

Um script é recarregado sozinho quando você ativa, desativa ou recarrega. Ele não é
recarregado ao editar o arquivo sem clicar em **Recarregar**.

## Callbacks

Um script define funções com estes nomes. Todas são opcionais; só as que existirem são chamadas.

| Callback | Quando é chamado |
| --- | --- |
| `on_load()` | Ao carregar o script (ativar, recarregar ou abrir o app com ele ativo). |
| `on_unload()` | Ao desativar, remover ou recarregar o script. |
| `on_stream_started()` | A transmissão começou (algum destino ficou ativo). |
| `on_stream_stopped()` | A transmissão terminou. |
| `on_recording_started()` | A gravação começou. |
| `on_recording_stopped()` | A gravação terminou. |
| `on_scene_changed(scene_name)` | A cena do programa mudou; recebe o nome da nova cena. |
| `on_chat_message(platform, user, text)` | Chegou uma mensagem de chat (`platform` é `twitch`, `youtube` ou `kick`). Eventos do chat não são enviados. |
| `on_timer(id)` | Um timer criado com `set_timer` venceu; recebe o id do timer. |

## Funções disponíveis

**Cenas e fontes** (nomes sem diferença de maiúsculas/minúsculas)

- `switch_scene(name)`: troca a cena do programa.
- `set_preview_scene(name)`: troca a cena de prévia.
- `transition()`: executa a transição (prévia vai ao ar).
- `set_source_visible(scene, source, visible)`: mostra ou esconde uma fonte da cena.
- `set_text(scene, source, text)`: troca o texto de uma fonte de texto.
- `scene_names()`: lista (array) com os nomes das cenas.
- `current_scene()`: nome da cena do programa.

**Áudio**

- `set_mute(channel, muted)`: muta ou desmuta um canal do mixer (`true` ou `false`).
- `set_volume_db(channel, db)`: ajusta o volume de um canal em decibéis.

**Transmissão e gravação**

- `start_stream()` e `stop_stream()`.
- `start_recording()` e `stop_recording()`.
- `save_replay()`: salva o replay buffer.
- `is_live()` e `is_recording()`: `true` ou `false`.

**Timers**

- `set_timer(id, ms, repeat)`: agenda `on_timer(id)` em `ms` milissegundos (mínimo 10 ms, até
  32 timers por script). `repeat` é `true` para repetir.
- `clear_timer(id)`: cancela o timer.

**Armazenamento do script**

- `get_setting(key)`: devolve o texto salvo, ou `()` se a chave não existe.
- `set_setting(key, value)`: salva um valor (é guardado como texto). Fica num arquivo separado,
  próximo da lista de scripts, e sobrevive a reinícios.

**Diversos**

- `log(text)`: escreve no log do script.

Nomes que não existem (cena, fonte, canal) não param o script: ele registra um aviso no log e
segue em frente. Use `get_setting` quando precisar guardar estado entre eventos. Variáveis
globais do script não são preservadas entre callbacks, exceto as criadas no topo do arquivo.

## Limites de segurança

| Limite | Valor |
| --- | --- |
| Operações por callback | 1.000.000 |
| Tempo máximo de um callback | 200 ms |
| Profundidade de chamadas | 32 |
| Texto criado pelo script | 64 KB |
| Listas e mapas | 10.000 itens e 1.000 entradas |
| Ações por segundo (cenas, áudio, transmissão) | 20 |

Se um script estourar um limite de operações, tempo ou tamanho, ele é **desativado** e o motivo
aparece em vermelho na lista. Corrija o arquivo, use **Recarregar** e ative de novo. Erros comuns
(por exemplo, `throw` ou uma conta inválida) só aparecem no log e o script continua ativo. Erro
de sintaxe impede o script de carregar e também o desativa.

## Exemplos

### 1. Trocar de cena quando a live começar

```rhai
// Troca para a cena "Live" assim que a transmissão começa.
fn on_stream_started() {
    switch_scene("Live");
}
```

### 2. Mutar o microfone ao entrar na cena BRB

```rhai
// Muta o microfone ao entrar na cena "BRB" e desmuta ao sair.
fn on_scene_changed(nome) {
    set_mute("Microfone", nome == "BRB");
}
```

### 3. Contador regressivo em uma fonte de texto

```rhai
// Contador regressivo de 60 s numa fonte de texto "Contador" da cena "Inicio".
// O valor restante fica no armazenamento do script (get_setting / set_setting).
fn on_load() {
    if get_setting("restante") == () {
        set_setting("restante", "60");
    }
    set_timer("contador", 1000, true);
}

fn on_timer(id) {
    if id != "contador" { return; }
    let restante = parse_int(get_setting("restante")) - 1;
    if restante < 0 { restante = 0; }
    set_setting("restante", restante.to_string());
    set_text("Inicio", "Contador", restante.to_string());
    if restante == 0 { clear_timer("contador"); }
}
```

Observação: o contador começa em 60 na primeira vez e continua de onde parou depois de reiniciar
o app. Para começar do zero de novo, remova a chave `restante` do armazenamento do script
(ou use `set_setting("restante", "60")` num script temporário).

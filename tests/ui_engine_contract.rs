//! Contrato entre a interface nativa e o motor: todo comando que a UI envia por
//! `engine.handle_command("...")` precisa ter um braço correspondente no `match method`
//! de `handle_command` em `src-rust/rpc/mod.rs`.
//!
//! Sem isso o motor responde `{"ok": false, "error": "Método desconhecido: ..."}` e a UI
//! ignora o erro em silêncio (foi assim que `dest_twitch_start` foi para produção).
//!
//! O teste só lê código-fonte (não depende de features): os arquivos de `native_ui` são
//! varridos mesmo com `--no-default-features`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Piso de sanidade: se a extração quebrar e achar quase nada, o teste de contrato
/// passaria em vão.
const MIN_UI_COMMANDS: usize = 20;

const UI_SOURCE_DIR: &str = "src-rust/native_ui";
const ENGINE_DISPATCH_FILE: &str = "src-rust/rpc/mod.rs";

/// Uma ocorrência de comando enviado pela UI.
struct UiCall {
    name: String,
    /// Caminho relativo à raiz do crate, com linha (para a mensagem de erro).
    location: String,
}

fn manifest_path(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(rel)
}

fn read_source(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("ler {}: {e}", path.display()))
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir).unwrap_or_else(|e| panic!("listar {}: {e}", dir.display()));
    for entry in entries {
        let path = entry.expect("entrada de diretório").path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// Literais entre aspas, como `(offset_da_aspa_inicial, conteúdo)`. Nomes de comando não
/// usam escapes, então basta alternar as aspas.
fn quoted_literals(text: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut idx = 0;
    while let Some(open) = text[idx..].find('"') {
        let start = idx + open + 1;
        let Some(close) = text[start..].find('"') else {
            break;
        };
        out.push((start - 1, &text[start..start + close]));
        idx = start + close + 1;
    }
    out
}

fn line_of(src: &str, offset: usize) -> usize {
    src[..offset].matches('\n').count() + 1
}

/// Extrai os comandos de todas as chamadas `.handle_command(...)` de um arquivo.
///
/// Aceita o nome como literal logo após o parêntese (mesmo em outra linha) ou como variável
/// cuja declaração `let x = ...;` anterior contém literais (ex.: `if active { "a" } else { "b" }`).
/// Variável sem declaração localizável vira erro, para não ser descartada em silêncio.
///
/// Também lê `.run_command(...)`, o helper da UI que repassa o nome ao motor e reporta falhas.
/// Um parâmetro de função repassado adiante (`fn run_command(&self, method: &'static str, …)`)
/// não é um comando: quem chama o helper é que é verificado.
fn ui_calls_in_file(path: &Path, unresolved: &mut Vec<String>) -> Vec<UiCall> {
    let src = read_source(path);
    let mut calls = Vec::new();
    for call in [".handle_command(", ".run_command("] {
        calls.extend(ui_calls_for(&src, path, call, unresolved));
    }
    calls
}

/// Literal com cara de nome de comando (`multistream_start`, `destinations.twitchLogin`).
fn looks_like_command(name: &str) -> bool {
    !name.is_empty()
        && name.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
}

/// Resolve `for (ident, ..) in fila` antes de `offset`: devolve o primeiro literal de cada
/// `fila.push((` do arquivo. `None` quando o padrão não se aplica.
fn queued_commands(src: &str, offset: usize, ident: &str) -> Option<Vec<(usize, String)>> {
    if ident.is_empty() {
        return None;
    }
    let pat = format!("for ({ident},");
    let for_pos = src[..offset].rfind(&pat)?;
    let after_in = src[for_pos..offset].find(" in ")? + for_pos + 4;
    let queue: String = src[after_in..]
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    if queue.is_empty() {
        return None;
    }
    let push = format!("{queue}.push((");
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(p) = src[from..].find(&push) {
        let start = from + p + push.len();
        from = start;
        let rest = src[start..].trim_start();
        if let Some(lit) = rest.strip_prefix('"') {
            let name = lit.split('"').next().unwrap_or_default().to_string();
            out.push((src.len() - rest.len(), name));
        }
    }
    (!out.is_empty()).then_some(out)
}

/// `ident` é parâmetro da função que contém `offset` (repasse, não comando literal).
fn is_forwarded_param(src: &str, offset: usize, ident: &str) -> bool {
    let Some(fn_pos) = src[..offset].rfind("fn ") else {
        return false;
    };
    let sig_end = src[fn_pos..offset].find('{').map_or(offset, |e| fn_pos + e);
    src[fn_pos..sig_end].contains(&format!("{ident}:"))
}

fn ui_calls_for(src: &str, path: &Path, call: &str, unresolved: &mut Vec<String>) -> Vec<UiCall> {
    let src = src.to_string();
    let rel = path
        .strip_prefix(env!("CARGO_MANIFEST_DIR"))
        .unwrap_or(path)
        .display()
        .to_string();
    let mut calls = Vec::new();
    let mut from = 0;

    while let Some(pos) = src[from..].find(call) {
        let arg_start = from + pos + call.len();
        from = arg_start;
        let rest = src[arg_start..].trim_start();
        let offset = src.len() - rest.len();

        if let Some(after_quote) = rest.strip_prefix('"') {
            let name = after_quote.split('"').next().unwrap_or_default();
            calls.push(UiCall {
                name: name.to_string(),
                location: format!("{rel}:{}", line_of(&src, offset)),
            });
            continue;
        }

        let ident: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        let decl = [format!("let {ident} ="), format!("let mut {ident} =")]
            .iter()
            .filter_map(|pat| src[..offset].rfind(pat.as_str()))
            .max();
        if !ident.is_empty() && is_forwarded_param(&src, offset, &ident) {
            continue;
        }
        // `for (ident, ..) in fila { ...call(ident, ..) }`: os comandos são os primeiros literais
        // de cada `fila.push((\"cmd\", ..))` do arquivo.
        if let Some(queued) = queued_commands(&src, offset, &ident) {
            for (lit_off, name) in queued {
                calls.push(UiCall {
                    name,
                    location: format!("{rel}:{}", line_of(&src, lit_off)),
                });
            }
            continue;
        }
        let Some(decl) = decl.filter(|_| !ident.is_empty()) else {
            unresolved.push(format!(
                "{rel}:{}: argumento de {call} não resolvido (`{}`)",
                line_of(&src, offset),
                rest.lines().next().unwrap_or_default()
            ));
            continue;
        };
        let end = src[decl..].find(';').map_or(src.len(), |e| decl + e);
        for (lit_off, name) in quoted_literals(&src[decl..end]) {
            if !looks_like_command(name) {
                continue;
            }
            calls.push(UiCall {
                name: name.to_string(),
                location: format!("{rel}:{}", line_of(&src, decl + lit_off)),
            });
        }
    }
    calls
}

/// Todos os comandos que a interface envia, com a primeira localização de cada um.
fn ui_commands(unresolved: &mut Vec<String>) -> BTreeMap<String, Vec<String>> {
    let mut files = Vec::new();
    collect_rs_files(&manifest_path(UI_SOURCE_DIR), &mut files);
    assert!(!files.is_empty(), "nenhum fonte em {UI_SOURCE_DIR}");
    files.sort();

    let mut commands: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for file in &files {
        for call in ui_calls_in_file(file, unresolved) {
            commands.entry(call.name).or_default().push(call.location);
        }
    }
    commands
}

/// Nomes aceitos pelo `match method` de `handle_command` (aliases com ponto e com underline).
fn engine_dispatch_names() -> BTreeSet<String> {
    let src = read_source(&manifest_path(ENGINE_DISPATCH_FILE));
    let fn_start = src
        .find("pub async fn handle_command")
        .expect("handle_command não encontrado em rpc/mod.rs");
    let body = &src[fn_start..];
    let match_pos = body
        .find("match method {")
        .expect("`match method {` não encontrado em handle_command");

    // Braços ficam com indentação de 12 espaços; o `_ =>` final é o fallback "Método desconhecido".
    let mut names = BTreeSet::new();
    let mut in_head = false;
    for line in body[match_pos..].lines().skip(1) {
        if line.starts_with("            _ =>") {
            break;
        }
        if !in_head {
            let arm_level = line.starts_with("            ") && !line.starts_with("             ");
            let trimmed = line.trim_start();
            if !(arm_level && (trimmed.starts_with('"') || trimmed.starts_with('|'))) {
                continue;
            }
            in_head = true;
        }
        let head = line.find("=>").map_or(line, |i| &line[..i]);
        for (_, name) in quoted_literals(head) {
            names.insert(name.to_string());
        }
        if line.contains("=>") {
            in_head = false;
        }
    }
    names
}

#[test]
fn ui_command_extraction_finds_enough_commands() {
    let mut unresolved = Vec::new();
    let commands = ui_commands(&mut unresolved);

    assert!(
        unresolved.is_empty(),
        "chamadas com comando dinâmico não resolvidas:\n  {}",
        unresolved.join("\n  ")
    );
    assert!(
        commands.len() >= MIN_UI_COMMANDS,
        "a extração achou só {} comandos da UI (esperado >= {MIN_UI_COMMANDS}); \
         o scanner pode ter quebrado",
        commands.len()
    );
}

#[test]
fn every_ui_command_is_handled_by_engine() {
    let mut unresolved = Vec::new();
    let commands = ui_commands(&mut unresolved);
    assert!(
        unresolved.is_empty(),
        "chamadas com comando dinâmico não resolvidas:\n  {}",
        unresolved.join("\n  ")
    );

    let handled = engine_dispatch_names();
    assert!(
        handled.len() >= MIN_UI_COMMANDS,
        "o scanner achou só {} braços em handle_command; o parser pode ter quebrado",
        handled.len()
    );

    let mut missing = Vec::new();
    for (name, locations) in &commands {
        if !handled.contains(name) {
            for location in locations {
                missing.push(format!(
                    "{location}: comando \"{name}\" não tem braço em handle_command"
                ));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "a UI envia comandos que o motor não conhece ({} ocorrências):\n  {}",
        missing.len(),
        missing.join("\n  ")
    );
}

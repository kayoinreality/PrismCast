fn main() {
    embed_ffmpeg();
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=build/icon.ico");
        println!("cargo:rerun-if-changed=build/prismcast.manifest");

        let mut res = winresource::WindowsResource::new();
        if std::path::Path::new("build/icon.ico").exists() {
            res.set_icon("build/icon.ico");
        }
        if std::path::Path::new("build/prismcast.manifest").exists() {
            res.set_manifest_file("build/prismcast.manifest");
        }
        res.set("ProductName", "PrismCast Studio");
        res.set(
            "FileDescription",
            "PrismCast Studio — Estúdio de Transmissão 100% Nativo em Rust",
        );
        res.set("LegalCopyright", "MIT License — PrismCast Contributors");
        let _ = res.compile();
    }
}

/// Feature `embed-ffmpeg`: gera `OUT_DIR/ffmpeg_embed_gen.rs` com o binário apontado por
/// `PRISMCAST_FFMPEG_EMBED` (caminho absoluto ou relativo à raiz do pacote). Sem a feature, nada.
fn embed_ffmpeg() {
    println!("cargo:rerun-if-env-changed=PRISMCAST_FFMPEG_EMBED");
    if std::env::var_os("CARGO_FEATURE_EMBED_FFMPEG").is_none() {
        return;
    }
    let raw = std::env::var("PRISMCAST_FFMPEG_EMBED").unwrap_or_else(|_| {
        panic!("a feature embed-ffmpeg exige PRISMCAST_FFMPEG_EMBED=<caminho do ffmpeg>")
    });
    let mut path = std::path::PathBuf::from(&raw);
    if path.is_relative() {
        let root = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
        path = std::path::Path::new(&root).join(path);
    }
    let path = path
        .canonicalize()
        .unwrap_or_else(|e| panic!("PRISMCAST_FFMPEG_EMBED inválido ({raw}): {e}"));
    let len = std::fs::metadata(&path)
        .unwrap_or_else(|e| panic!("não foi possível ler {}: {e}", path.display()))
        .len();
    println!("cargo:rerun-if-changed={}", path.display());
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let code = format!(
        "/// Binário do FFmpeg embutido em tempo de build.\n\
         pub const FFMPEG_BYTES: &[u8] = include_bytes!({:?});\n\
         /// Tamanho em bytes, usado para validar a cópia extraída.\n\
         pub const FFMPEG_LEN: u64 = {len};\n",
        path.to_string_lossy()
    );
    std::fs::write(out.join("ffmpeg_embed_gen.rs"), code).expect("gravar ffmpeg_embed_gen.rs");
}

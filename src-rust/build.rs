fn main() {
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

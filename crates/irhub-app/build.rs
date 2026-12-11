fn main() {
    println!("cargo:rerun-if-env-changed=IRHUB_VERSION");
    let version = std::env::var("IRHUB_VERSION")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| std::env::var("CARGO_PKG_VERSION").unwrap_or_default());
    println!("cargo:rustc-env=IRHUB_VERSION={version}");

    let libraries = std::collections::HashMap::from([(
        "lucide".to_string(),
        std::path::PathBuf::from(lucide_slint::lib()),
    )]);
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent-dark".into())
        .with_library_paths(libraries);
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint UI failed to compile");

    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/logo.ico");
        res.set("ProductName", "irHub");
        res.set("FileDescription", "irHub");
        res.set("ProductVersion", &version);
        if let Err(e) = res.compile() {
            println!("cargo:warning=could not embed the Windows icon: {e}");
        }
    }
}

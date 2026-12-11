//! Prints detected apps
//! `cargo run -p irhub-platform --example detect_apps` to check changes

#![allow(clippy::print_stdout)]

use irhub_core::detect::{Catalog, detect};
use irhub_core::ports::Platform;
use irhub_platform::OsPlatform;

fn main() {
    let platform = OsPlatform::new();
    let catalog = Catalog::builtin();
    let started = std::time::Instant::now();
    let inventory = platform.inventory(&catalog.exe_names());
    let found = detect(catalog, &inventory, |p| platform.file_exists(p));
    println!(
        "{} installed programs, {} shortcuts, {} running catalog processes ({} ms)\n",
        inventory.installed.len(),
        inventory.shortcuts.len(),
        inventory.running.len(),
        started.elapsed().as_millis()
    );
    for d in &found {
        println!("{:<22} {:<10} {}", d.name, format!("{:?}", d.source), d.path);
    }
    let missing: Vec<&str> = catalog
        .apps
        .iter()
        .filter(|a| !found.iter().any(|d| d.id == a.id))
        .map(|a| a.name.as_str())
        .collect();
    println!("\nNot found: {}", missing.join(", "));
}

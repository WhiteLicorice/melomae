//! Export the generated TypeScript bindings (ticket 18).
//!
//! Usage: `export-bindings <output file>`. The same Specta builder that
//! the app registers writes the plain TypeScript file, so the committed
//! file and the handler cannot drift apart.

fn main() {
    let Some(output) = std::env::args().nth(1) else {
        eprintln!("usage: export-bindings <output file>");
        std::process::exit(2);
    };
    let builder = melomae_lib::specta_builder::<tauri::Wry>();
    if let Err(error) = builder.export(melomae_lib::typescript_config(), output) {
        eprintln!("bindings export failed: {error}");
        std::process::exit(1);
    }
}

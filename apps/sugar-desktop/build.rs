include!("../../tools/local_catalogs.rs");

fn main() {
    embed_local_catalogs(&[("settings-catalog.json", "{}")]);
    println!("cargo:rerun-if-changed=icons");
    println!("cargo:rerun-if-changed=ui");
    tauri_build::build();
}

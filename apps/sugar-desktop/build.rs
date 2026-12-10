include!("../../tools/local_catalogs.rs");

fn main() {
    embed_local_catalogs(&[("settings-catalog.json", "{}")]);
    tauri_build::build();
}

include!("../../tools/local_catalogs.rs");

fn main() {
    embed_local_catalogs(&[("settings-catalog.json", "{}")]);
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git").args(args).output().ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    if let Some(head) = git(&["rev-parse", "HEAD"]) {
        println!("cargo:rustc-env=SUGAR_APP_COMMIT={head}");
        if let Some(path) = git(&["rev-parse", "--git-path", "HEAD"]) {
            println!("cargo:rerun-if-changed={path}");
        }
        if let Some(reference) = git(&["symbolic-ref", "HEAD"])
            && let Some(path) = git(&["rev-parse", "--git-path", &reference])
        {
            println!("cargo:rerun-if-changed={path}");
        }
        if let Some(path) = git(&["rev-parse", "--git-path", "packed-refs"])
            && std::path::Path::new(&path).is_file()
        {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    println!("cargo:rerun-if-changed=icons");
    println!("cargo:rerun-if-changed=ui");
    tauri_build::build();
}

use std::{env, fs, path::PathBuf};

fn embed_local_catalogs(defaults: &[(&str, &str)]) {
    const VARIABLE: &str = "SUGAR_LOCAL_CATALOGS";
    println!("cargo:rerun-if-env-changed={VARIABLE}");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory"));
    let local = env::var_os(VARIABLE).map(PathBuf::from);
    if let Some(dir) = &local {
        assert!(dir.is_absolute() && dir.is_dir(), "{VARIABLE} must be an existing absolute directory");
    }
    for &(name, empty) in defaults {
        let target = out.join(name);
        if let Some(dir) = &local {
            let source = dir.join(name);
            println!("cargo:rerun-if-changed={}", source.display());
            fs::copy(&source, target)
                .unwrap_or_else(|error| panic!("Cannot read local catalog {name}: {error}"));
        } else {
            fs::write(target, empty).expect("write empty source-build catalog");
        }
    }
}

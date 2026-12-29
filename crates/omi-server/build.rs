use std::path::{Path, PathBuf};

fn emit_rerun_recursive(dir: &Path) {
    println!("cargo:rerun-if-changed={}", dir.display());
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|x| x.path())).collect();
    paths.sort();
    for p in paths {
        if p.is_dir() {
            emit_rerun_recursive(&p);
        } else {
            println!("cargo:rerun-if-changed={}", p.display());
        }
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed=OMI_EMBED_WEBDIST");

    let manifest_dir = PathBuf::from(
        std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set by Cargo"),
    );
    let default_dir = manifest_dir.join("webdist");

    let chosen = match std::env::var("OMI_EMBED_WEBDIST")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            let p = PathBuf::from(&raw);
            let resolved = if p.is_absolute() {
                p
            } else {
                manifest_dir.join(p)
            };
            assert!(
                resolved.is_dir(),
                "OMI_EMBED_WEBDIST={raw:?} resolved to {}, which is not an existing directory",
                resolved.display()
            );
            assert!(
                resolved.join("index.html").is_file(),
                "OMI_EMBED_WEBDIST={raw:?} resolved to {}, which is missing required index.html",
                resolved.display()
            );
            resolved
        }
        None => default_dir,
    };

    emit_rerun_recursive(&chosen);
    println!("cargo:rustc-env=OMI_WEBDIST_DIR={}", chosen.display());
}

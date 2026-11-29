//! Prepares viewer assets in `OUT_DIR` for embedding:
//! - `core.wasm`: `ltxp_core` built for `wasm32-unknown-unknown` (needs `rustup target add
//!   wasm32-unknown-unknown`)
//! - the pinned pdf.js build, fetched unless `LTXP_PDFJS_DIR` already holds `pdf.min.mjs`,
//!   `pdf.worker.min.mjs` and `pdf_viewer.css`
use std::path::{Path, PathBuf};
use std::process::Command;

const PDFJS_VERSION: &str = "4.10.38";
const FILES: [(&str, &str); 3] = [
    ("package/build/pdf.min.mjs", "pdf.min.mjs"),
    ("package/build/pdf.worker.min.mjs", "pdf.worker.min.mjs"),
    ("package/web/pdf_viewer.css", "pdf_viewer.css"),
];

fn main() {
    println!("cargo:rerun-if-env-changed=LTXP_PDFJS_DIR");
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("cargo sets OUT_DIR"));
    build_core_wasm(&out);
    fetch_pdfjs(&out);
}

/// Builds `ltxp_core` as WASM into `out/core.wasm`, in its own target dir so the nested cargo
/// does not wait on the outer build's lock.
fn build_core_wasm(out: &Path) {
    let core = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ltxp_core");
    println!("cargo:rerun-if-changed={}", core.join("src").display());
    println!(
        "cargo:rerun-if-changed={}",
        core.join("Cargo.toml").display()
    );
    let target_dir = out.join("core-target");
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let ok = Command::new(cargo)
        .args([
            "build",
            "--release",
            "--target",
            "wasm32-unknown-unknown",
            "--manifest-path",
        ])
        .arg(core.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&target_dir)
        // a configured shared `build.build-dir` would make this wait on the outer build's lock
        .arg("--config")
        .arg(format!(
            "build.build-dir={:?}",
            target_dir.display().to_string()
        ))
        // the outer build's flags and jobserver are not for this build; inheriting the
        // jobserver can deadlock
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("CARGO_MAKEFLAGS")
        .env_remove("MAKEFLAGS")
        .env_remove("MFLAGS")
        .status()
        .is_ok_and(|s| s.success());
    assert!(
        ok,
        "building ltxp_core for wasm32-unknown-unknown failed; run `rustup target add wasm32-unknown-unknown`"
    );
    std::fs::copy(
        target_dir.join("wasm32-unknown-unknown/release/ltxp_core.wasm"),
        out.join("core.wasm"),
    )
    .expect("core.wasm was built");
}

fn fetch_pdfjs(out: &Path) {
    if let Ok(dir) = std::env::var("LTXP_PDFJS_DIR") {
        for (_, name) in FILES {
            std::fs::copy(Path::new(&dir).join(name), out.join(name))
                .expect("LTXP_PDFJS_DIR lacks a pdf.js file");
        }
        return;
    }
    if FILES.iter().all(|(_, name)| out.join(name).exists()) {
        return;
    }
    let tgz = out.join("pdfjs.tgz");
    let url = format!("https://registry.npmjs.org/pdfjs-dist/-/pdfjs-dist-{PDFJS_VERSION}.tgz");
    let ok = Command::new("curl")
        .args(["-fsSL", "--retry", "3", "-o"])
        .arg(&tgz)
        .arg(&url)
        .status()
        .is_ok_and(|s| s.success());
    assert!(
        ok,
        "downloading {url} failed; set LTXP_PDFJS_DIR to a directory with the pdf.js files"
    );
    let ok = Command::new("tar")
        .arg("-xzf")
        .arg(&tgz)
        .arg("-C")
        .arg(out)
        .args(FILES.map(|(p, _)| p))
        .status()
        .is_ok_and(|s| s.success());
    assert!(ok, "extracting pdf.js failed");
    for (p, name) in FILES {
        std::fs::rename(out.join(p), out.join(name)).expect("extracted pdf.js file exists");
    }
}

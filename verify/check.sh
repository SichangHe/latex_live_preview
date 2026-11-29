#!/bin/sh
# Checks every `verus!` specification in ltxp_core with `cargo verus`, in a container built
# from verify/Dockerfile (the prebuilt Verus needs glibc 2.39). Exit status 0 means all verified.
# Env: VERUS_DIR, an unpacked Verus release (default: release 0.2026.11.22, matching the `vstd`
# crate version in ltxp_core/Cargo.toml).
set -eu
verus_dir=${VERUS_DIR:-/ssd1/sichangheagent/.tools/verus-0.2026.11.22/verus-x86-linux}
root=$(cd "$(dirname "$0")/.." && pwd)
docker image inspect ltxp-verus >/dev/null 2>&1 || docker build -q -t ltxp-verus "$root/verify" >/dev/null
mkdir -p "$root/target/verus-home"
exec docker run --rm -u "$(id -u):$(id -g)" \
    -v "$verus_dir:/verus:ro" -v "$HOME/.rustup:/rustup:ro" -v "$root/target/verus-home:/cargohome" \
    -v "$HOME/.cargo/registry:/cargohome/registry" -v "$HOME/.cargo/bin/rustup:/usr/local/bin/rustup:ro" \
    -v "$root:/work" -w /work/ltxp_core \
    -e RUSTUP_HOME=/rustup -e CARGO_HOME=/cargohome -e HOME=/tmp -e RUSTUP_TOOLCHAIN=1.100.0 \
    -e CARGO_TARGET_DIR=/work/target/verus -e PATH=/verus:/rustup/toolchains/1.100.0-x86_64-unknown-linux-gnu/bin:/usr/local/bin:/usr/bin:/bin \
    ltxp-verus cargo-verus verus focus "$@"

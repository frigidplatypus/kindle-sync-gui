# Project override: Rust workspace lives in src-tauri/, not the repo root.
set -euo pipefail
cd src-tauri
cargo build --workspace --locked

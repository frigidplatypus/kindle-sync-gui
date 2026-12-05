# Project override: Rust workspace lives in src-tauri/, not the repo root.
set -euo pipefail
mode="${1:-check}"
cd src-tauri
if [[ "${mode}" == correct ]]; then
  cargo fmt --all
fi
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings

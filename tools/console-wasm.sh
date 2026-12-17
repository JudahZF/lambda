#!/usr/bin/env bash
# Run from the workspace root in the development shell or Nix build.
set -euo pipefail
target=wasm32-unknown-unknown
flags=()
if [[ ${1:-} == --test ]]; then
  mkdir -p web/src/wasm
  cargo test --locked -p lambda-protocol --test messages export_console_fixtures -- --ignored
  flags+=(--features wire-tests)
fi
cargo build --locked "${flags[@]}" -p lambda-console --target "$target" --release
wasm-bindgen --target web --out-name console --out-dir web/src/wasm \
  "${CARGO_TARGET_DIR:-target}/$target/release/lambda_console.wasm"

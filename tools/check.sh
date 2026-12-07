#!/usr/bin/env bash
# Every rule of this repository that a tool can check. A change is done when this passes.
# Run it in the dev shell: `nix develop -c tools/check.sh`.
# Arguments choose the tests, as for `cargo test`: `tools/check.sh -p lambda-host`.
# With no argument, every test runs.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings

# Outside tests, a failure is returned and not unwrapped. A call that cannot fail carries
# `#[allow(clippy::expect_used, reason = "...")]`.
cargo clippy --workspace --lib --bins -- -D warnings -D clippy::unwrap_used -D clippy::expect_used

if [ $# -eq 0 ]; then set -- --workspace; fi
cargo test "$@"

# spec/vectors is the output of lambda-vectors. It is not edited by hand.
cargo run --quiet -p lambda-vectors -- check

# A client reaches an engine only through the protocol.
if cargo tree -p lambda-client --edges normal --prefix none | grep -E '^lambda-(host|engine) '; then
    echo "error: lambda-client depends on an engine crate" >&2
    exit 1
fi

# The web UI: types, tests and the bundle.
pnpm --dir web install --frozen-lockfile
pnpm --dir web run check

# The plug-in helpers of the flake speak the protocol of the Superposition revision in Cargo.toml.
revision=$(sed -n 's|^sp-protocol = .*superposition\.git", rev = "\([0-9a-f]*\)".*|\1|p' Cargo.toml)
if ! grep -q "\"rev\": \"$revision\"" flake.lock; then
    echo "error: flake.lock does not pin Superposition at $revision (Cargo.toml)" >&2
    exit 1
fi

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

# Every crate states its license.
if cargo metadata --format-version 1 --no-deps | grep -q '"license":null'; then
    echo "error: a workspace crate has no license in its Cargo.toml" >&2
    exit 1
fi

# A third-party crate has a license that a closed product can link, and comes from crates.io or
# one of Quanta's public repositories (deny.toml).
cargo deny check licenses sources

# Every git crate in Cargo.lock is pinned at a revision of its repository's `main`. A revision on
# another branch, or on a history that is rewritten later, disappears and the build breaks.
mirror=$(mktemp -d)
trap 'rm -rf "$mirror"' EXIT
git -C "$mirror" init --quiet --bare
remote=0
while read -r url revision; do
    remote=$((remote + 1))
    git -C "$mirror" remote add "pin$remote" "$url"
    git -C "$mirror" fetch --quiet --filter=tree:0 "pin$remote" refs/heads/main
    if ! GIT_NO_LAZY_FETCH=1 git -C "$mirror" merge-base --is-ancestor "$revision" FETCH_HEAD \
        2>/dev/null; then
        echo "error: Cargo.lock pins $url at $revision, which is not on its main." >&2
        echo "Merge the change to its main first, then pin the merged revision" \
            "(docs/architecture.md, section 1)." >&2
        exit 1
    fi
done < <(sed -n 's|^source = "git+\([^?#]*\).*#\([0-9a-f]*\)"$|\1 \2|p' Cargo.lock | sort -u)

# The MIT crates link no AGPL crate. So a client reaches an engine only through the protocol,
# and the show model gets the FX catalogue from lambda-catalogue, not from the kernels.
for crate in lambda-catalogue lambda-model lambda-protocol lambda-client lambda-preamp-driver \
    ah-dt-preamp ah-dt-driver preamp-driver-example; do
    if cargo tree -p "$crate" --edges normal --prefix none |
        grep -E '^(lambda|lambda-console|lambda-dsp|lambda-engine|lambda-engine-bin|lambda-host|lambda-vectors) v'; then
        echo "error: $crate (MIT) depends on an AGPL crate" >&2
        exit 1
    fi
done

# The web UI: types, tests and the bundle.
pnpm --dir web install --frozen-lockfile
pnpm --dir web run check

# The plug-in helpers of the flake speak the protocol of the Superposition revision in Cargo.toml.
revision=$(sed -n 's|^sp-protocol = .*superposition\.git", rev = "\([0-9a-f]*\)".*|\1|p' Cargo.toml)
if ! grep -q "\"rev\": \"$revision\"" flake.lock; then
    echo "error: flake.lock does not pin Superposition at $revision (Cargo.toml)" >&2
    exit 1
fi

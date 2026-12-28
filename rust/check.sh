#!/usr/bin/env bash
# Everything CI checks. Works offline: outside libraries are in vendor/.
set -euo pipefail
cd "$(dirname "$0")"
tmp_home="$(mktemp -d)"
trap 'rm -rf "$tmp_home"' EXIT
export BOBS_HOME="$tmp_home/bobs"
bash -n install.sh
cargo fmt --check
cargo clippy --all-targets --locked --offline -- -D warnings
cargo build --example fake_acp --locked --offline
cargo test --all-targets --locked --offline

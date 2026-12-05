#!/usr/bin/env bash
set -euo pipefail

output=$1
case "$output" in /*) ;; *) output="$PWD/$output" ;; esac
cd "$(dirname "$0")/.."
starter=$PWD
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"

tar -cf - Cargo.toml Cargo.lock rust-toolchain.toml justfile sdk support parity strategies signals scripts templates |
  tar -xf - -C "$scratch"
cd "$scratch"
bash scripts/new-signal.sh signal_fixture
scripts/build.sh --signal signal_fixture
cd "$starter"
BB_SIGNAL_COMPONENT="$scratch/dist/signal_fixture.wasm" \
  cargo test --locked --workspace the_signal_template_exports_the_frozen_world
mkdir -p "$(dirname "$output")"
cp "$scratch/dist/signal_fixture.wasm" "$output"
cp "$scratch/dist/signal_fixture.wasm.sha256" "$output.sha256"

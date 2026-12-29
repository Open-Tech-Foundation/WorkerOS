#!/bin/sh
# Build workeros.wasm, which the SDK loads.
set -eu
cd "$(dirname "$0")/../.."
cargo build -q --release -p workeros-wasm --target wasm32-unknown-unknown
cp "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/release/workeros_wasm.wasm" packages/workeros/workeros.wasm

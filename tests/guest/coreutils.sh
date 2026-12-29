#!/bin/sh
# Build our coreutils for ARM64 in the test container: coreutils.sh OUTPUT
# The result is kept in target/guest and reused until its sources change.
set -eu
cd "$(dirname "$0")/../.."
src=crates/wsh-utils
key=$(cat $src/Cargo.toml $src/Cargo.lock $src/src/*.rs | sha256sum | cut -c1-16)
built=target/guest/coreutils-$key
if [ ! -e "$built" ]; then
  mkdir -p target/guest
  dir=$(mktemp -d)
  trap 'rm -rf "$dir"' EXIT
  cp -r $src/Cargo.toml $src/Cargo.lock $src/src "$dir/"
  mkdir "$dir/.cargo"
  # The container has no network, so the crates are fetched here.
  (cd "$dir" && cargo vendor --locked vendor >.cargo/config.toml 2>/dev/null)
  tar -C "$dir" -cf - . | docker run --rm -i --network none workeros-test-tools sh -c '
    mkdir /w && cd /w && tar xf - &&
    CC_aarch64_unknown_linux_musl=musl-gcc \
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld \
    cargo build -q --release --offline --target aarch64-unknown-linux-musl >&2 &&
    cat target/aarch64-unknown-linux-musl/release/coreutils' >"$built.part"
  mv "$built.part" "$built"
fi
cp "$built" "$1"

#!/bin/sh
# Build one of our Rust programs for ARM64 in the test container:
# rust.sh CRATE PROGRAM OUTPUT. The result is kept in target/guest and reused until
# its sources change.
set -eu
cd "$(dirname "$0")/../.."
src=crates/$1
key=$(cat $src/Cargo.toml $src/Cargo.lock $src/src/*.rs | sha256sum | cut -c1-16)
built=target/guest/$2-$key
if [ ! -e "$built" ]; then
  mkdir -p target/guest
  dir=$(mktemp -d)
  part=$(mktemp "$built.XXXXXX")
  trap 'rm -rf "$dir" "$part"' EXIT
  cp -r $src/Cargo.toml $src/Cargo.lock $src/src "$dir/"
  mkdir "$dir/.cargo"
  # The container has no network, so the crates are fetched here.
  (cd "$dir" && cargo vendor --locked vendor >.cargo/config.toml 2>/dev/null)
  tar -C "$dir" -cf - . | docker run --rm -i --network none workeros-test-tools sh -c '
    mkdir /w && cd /w && tar xf - &&
    CC_aarch64_unknown_linux_musl=musl-gcc \
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld \
    cargo build -q --release --offline --target aarch64-unknown-linux-musl >&2 &&
    cat target/aarch64-unknown-linux-musl/release/'"$2" >"$part"
  mv "$part" "$built"
fi
install -m 755 "$built" "$3"

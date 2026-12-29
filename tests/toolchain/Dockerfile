# Tools for building ARM64 test programs and checking results against QEMU.
# Used only for testing: nothing from this image ships with WorkerOS.
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
      gcc-aarch64-linux-gnu libc6-dev-arm64-cross qemu-user make wget ca-certificates \
  && rm -rf /var/lib/apt/lists/*
# musl, the reference C library (SPEC.md 6.3), built for ARM64.
RUN wget -q https://musl.libc.org/releases/musl-1.2.5.tar.gz -O /tmp/musl.tgz \
  && echo "a9a118bbe84d8764da0ea0d28b3ab3fae8477fc7e4085d90102b8596fc7c75e4  /tmp/musl.tgz" | sha256sum -c \
  && mkdir /tmp/musl && tar xzf /tmp/musl.tgz -C /tmp/musl --strip-components=1 \
  && cd /tmp/musl && CC=aarch64-linux-gnu-gcc CROSS_COMPILE=aarch64-linux-gnu- \
     ./configure --target=aarch64 --prefix=/opt/musl --disable-shared >/dev/null \
  && make -j8 >/dev/null && make install >/dev/null && rm -rf /tmp/musl*
ENV PATH=/opt/musl/bin:$PATH
# Rust, for guest programs that use the full standard library.
ADD --checksum=sha256:a6e35741daaac7978e7f485b564a783d13b6740a1ecf3e80c2e71696ca5cabb2 \
  https://static.rust-lang.org/dist/rustc-1.98.1-x86_64-unknown-linux-gnu.tar.gz /tmp/rustc.tgz
ADD --checksum=sha256:630ed4ccdc9877864aa3bd8689161dffd8987c7a923bf01e50c7d8affef7ae47 \
  https://static.rust-lang.org/dist/rust-std-1.98.1-aarch64-unknown-linux-musl.tar.gz /tmp/std.tgz
RUN for f in rustc std; do \
      mkdir /tmp/$f && tar xzf /tmp/$f.tgz -C /tmp/$f --strip-components=1 \
      && /tmp/$f/install.sh --prefix=/opt/rust --disable-ldconfig >/dev/null || exit 1; \
    done && rm -rf /tmp/rustc* /tmp/std*
ENV PATH=/opt/rust/bin:$PATH
RUN rustc --version

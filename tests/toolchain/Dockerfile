# Tools for building ARM64 test programs and checking results against QEMU.
# Used for testing. The website's playground also takes its shells and glibc from here.
FROM debian:trixie-slim AS tools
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
# Cargo and the build machine's own library and C compiler, for our coreutils.
ADD --checksum=sha256:3f1215b2a3b88c7aaa008b561bd4f39d6c6672fa7821e562ab6ba1a6d6f37f61 \
  https://static.rust-lang.org/dist/cargo-1.98.1-x86_64-unknown-linux-gnu.tar.gz /tmp/cargo.tgz
ADD --checksum=sha256:eddab0358cbd12aeb897716aab00d1db7b59696e85b9ac4982e72259a9a976b1 \
  https://static.rust-lang.org/dist/rust-std-1.98.1-x86_64-unknown-linux-gnu.tar.gz /tmp/std.tgz
RUN for f in cargo std; do \
      mkdir /tmp/$f && tar xzf /tmp/$f.tgz -C /tmp/$f --strip-components=1 \
      && /tmp/$f/install.sh --prefix=/opt/rust --disable-ldconfig >/dev/null || exit 1; \
    done && rm -rf /tmp/cargo* /tmp/std* \
  && apt-get update && apt-get install -y --no-install-recommends gcc libc6-dev \
  && rm -rf /var/lib/apt/lists/*

# Shells: dash linked statically with musl, bash dynamically with glibc.
FROM tools AS dash
ADD --checksum=sha256:6a474ac46e8b0b32916c4c60df694c82058d3297d8b385b74508030ca4a8f28a \
  http://gondor.apana.org.au/~herbert/dash/files/dash-0.5.12.tar.gz /tmp/dash.tgz
RUN mkdir /tmp/dash && cd /tmp/dash && tar xzf ../dash.tgz --strip-components=1 \
  && ./configure --host=aarch64-linux-gnu CC=musl-gcc --enable-static >/dev/null \
  && make -j4 >/dev/null && aarch64-linux-gnu-strip src/dash

FROM tools AS bash
ADD --checksum=sha256:9599b22ecd1d5787ad7d3b7bf0c59f312b3396d1e281175dd1f8a4014da621ff \
  https://ftp.gnu.org/gnu/bash/bash-5.2.37.tar.gz /tmp/bash.tgz
RUN mkdir /tmp/bash && cd /tmp/bash && tar xzf ../bash.tgz --strip-components=1 \
  && ./configure --host=aarch64-linux-gnu --build=x86_64-linux-gnu --without-bash-malloc \
       CFLAGS="-O2 -std=gnu17 -w -Wno-implicit-function-declaration" CFLAGS_FOR_BUILD="-O1 -std=gnu17 -w" >/dev/null \
  && make -j4 >/dev/null && aarch64-linux-gnu-strip bash

FROM tools
COPY --from=dash /tmp/dash/src/dash /opt/guest/dash
COPY --from=bash /tmp/bash/bash /opt/guest/bash

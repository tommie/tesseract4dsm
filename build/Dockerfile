# Builds fully static (musl) binaries for DSM 7 on x86_64.
#
# The DS1513+ (Atom D2701) is x86-64-v1: no SSE4/AVX/POPCNT. Everything is
# compiled for the plain x86-64 baseline; Tesseract selects SIMD code paths at
# runtime and falls back to generic code on such CPUs. Never add -march=native.
#
# musl + static linking avoids depending on DSM's glibc (2.26 on DSM 7.1).

FROM alpine:3.25 AS base

RUN apk add --no-cache build-base cmake ninja git curl pkgconf linux-headers zlib-dev zlib-static libpng-dev libpng-static

ENV CFLAGS="-O2 -march=x86-64 -mtune=generic" \
    CXXFLAGS="-O2 -march=x86-64 -mtune=generic"

FROM base AS leptonica

# Page images are decoded in Rust and handed over as raw pixels, so Leptonica
# needs no codecs for input. It does need zlib, which Tesseract's PDF
# renderer uses to compress the text layer, and libpng, which Tesseract uses
# for in-memory LSTM line images (without it, Leptonica falls back to BMP and
# warns on every line).
ARG LEPTONICA_VERSION=1.85.0
RUN git clone --depth 1 -b ${LEPTONICA_VERSION} https://github.com/DanBloomberg/leptonica.git /src/leptonica \
 && cmake -S /src/leptonica -B /build/leptonica -G Ninja \
      -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX=/opt/static \
      -DBUILD_SHARED_LIBS=OFF -DBUILD_PROG=OFF -DSW_BUILD=OFF \
      -DZLIB_LIBRARY_RELEASE=/usr/lib/libz.a -DPNG_LIBRARY_RELEASE=/usr/lib/libpng.a \
      -DENABLE_ZLIB=ON -DENABLE_PNG=ON -DENABLE_GIF=OFF -DENABLE_JPEG=OFF \
      -DENABLE_TIFF=OFF -DENABLE_WEBP=OFF -DENABLE_OPENJPEG=OFF \
 && cmake --build /build/leptonica && cmake --install /build/leptonica

FROM leptonica AS deps

# OpenMP is off: we parallelize over pages/files ourselves, and ocrmypdf
# found OpenMP within Tesseract to be counter-productive.
ARG TESSERACT_VERSION=5.5.1
RUN git clone --depth 1 -b ${TESSERACT_VERSION} https://github.com/tesseract-ocr/tesseract.git /src/tesseract \
 && cmake -S /src/tesseract -B /build/tesseract -G Ninja \
      -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX=/opt/static \
      -DCMAKE_PREFIX_PATH=/opt/static \
      -DBUILD_SHARED_LIBS=OFF -DBUILD_TRAINING_TOOLS=OFF -DBUILD_TESTS=OFF \
      -DENABLE_NATIVE=OFF -DOPENMP_BUILD=OFF -DGRAPHICS_DISABLED=ON \
      -DDISABLE_ARCHIVE=ON -DDISABLE_CURL=ON -DDISABLE_TIFF=ON \
      -DCMAKE_EXE_LINKER_FLAGS="-static" \
 && cmake --build /build/tesseract && cmake --install /build/tesseract

FROM deps AS rust

# Only for compiling Rust; C/C++ deps above are already built.
ARG RUST_VERSION=stable
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH \
    TESSERACT_PREFIX=/opt/static
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain ${RUST_VERSION} \
      --default-host x86_64-unknown-linux-musl --component rustfmt,clippy \
 && rustc --version
# Lists the crates' licenses for the package's notices (build/notices.sh).
ARG CARGO_ABOUT_VERSION=0.9.3
# Its binary needs the "cli" feature; without it, install succeeds empty.
RUN cargo install --locked --root /opt/cargo --features cli cargo-about@${CARGO_ABOUT_VERSION} \
 && find /opt/cargo/registry -depth -delete
WORKDIR /src/app

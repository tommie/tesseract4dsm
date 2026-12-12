#!/bin/sh
# Writes the third-party notices of everything the package ships to $1:
# the C/C++ libraries linked into the binary, the Tesseract models, the Rust
# crates (cargo-about, see about.toml) and the UI's Vue runtime. Runs in the
# build container, which has Tesseract's and Leptonica's sources.
set -eu
out=$1
here=$(cd "$(dirname "$0")/.." && pwd)
cd "$here"

# The C libraries' license texts are committed (Alpine ships none), so they
# must belong to the versions in the image.
grep -v '^#' build/licenses/VERSIONS | while read -r pkg want; do
    got=$(apk info -d "$pkg" 2>/dev/null | sed -n "1s/^$pkg-\(.*\)-r[0-9]* description:.*/\1/p")
    if [ "$got" != "$want" ]; then
        echo "build/licenses: $pkg is $got in the build image, but the license text is for $want" >&2
        exit 1
    fi
done

section() {
    printf '\n==============================================================================\n%s\n==============================================================================\n\n' "$1"
}

{
    cat <<'HEAD'
Third-party software in Tesseract OCR for DSM (tesseract4dsm)

tesseract4dsm itself is licensed under the Apache License 2.0. It includes
the following software, under the licenses reproduced below.
HEAD

    section "Tesseract OCR (Apache-2.0), https://github.com/tesseract-ocr/tesseract"
    cat /src/tesseract/AUTHORS
    echo
    cat /src/tesseract/LICENSE

    section "Tesseract models: tessdata_fast, tessdata, tessdata_best (Apache-2.0)"
    echo "Copyright the Tesseract OCR authors, https://github.com/tesseract-ocr/tessdata_fast"
    echo "Licensed under the Apache License 2.0, reproduced above for Tesseract."

    section "Leptonica (BSD-2-Clause), http://www.leptonica.org"
    cat /src/leptonica/leptonica-license.txt

    section "musl libc (MIT), https://musl.libc.org"
    cat build/licenses/musl.txt

    section "zlib (Zlib), https://zlib.net"
    cat build/licenses/zlib.txt

    section "libpng (libpng-2.0), http://www.libpng.org"
    cat build/licenses/libpng.txt

    section "GCC runtime libraries: libstdc++, libgcc (GPL-3.0 with the GCC Runtime Library Exception)"
    cat build/licenses/gcc-runtime-exception.txt

    section "SQLite (public domain), https://sqlite.org"
    echo "The SQLite source code is in the public domain (https://sqlite.org/copyright.html)."

    section "Vue.js (MIT), https://vuejs.org"
    cat ui-src/node_modules/vue/LICENSE

    section "Rust standard library (MIT OR Apache-2.0), https://www.rust-lang.org"
    echo "Copyright the Rust Project Developers; licensed under the MIT license or the"
    echo "Apache License 2.0, at your option."

    section "Rust crates"
    cargo about generate --fail --locked build/about.hbs
} >"$out"

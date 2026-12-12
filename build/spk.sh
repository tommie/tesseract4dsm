#!/bin/sh
# Builds dist/tesseract4dsm_x86_64-v1_<version>-<build>.spk.
#
# The name carries the x86-64 ISA level the binary needs (v1, the baseline;
# see build/Dockerfile), so packages for other levels can sit next to it.
#
# The bundled Tesseract models are the tessdata_fast ones in
# build/models.lock (see tools/pin-models), 1.5-4 MB per language.
#
# SERVICE selects how the daemon is run: "systemd" (a systemd user unit via
# the systemd-user-unit resource, DSM >= 7.0-40761; restarts on crash) or
# "script" (a plain background process managed by start-stop-status).
set -eu

here=$(cd "$(dirname "$0")/.." && pwd)
cd "$here"

lock=build/models.lock
langs=$(sed -n 's|^sha256 tessdata_fast/\([^.]*\)\.traineddata .*|\1|p' "$lock")
commit=$(sed -n 's/^commit tessdata_fast //p' "$lock")
# The build number is the commit count, which only grows along main, so
# DSM sees every build as newer than the ones before (it orders packages by
# version, then build). A shallow clone would count wrong.
if [ -z "${BUILD:-}" ]; then
    [ "$(git rev-parse --is-shallow-repository)" = false ] || { echo "a full clone is needed for the build number" >&2; exit 1; }
    BUILD=$(git rev-list --count HEAD)
fi
SERVICE=${SERVICE:-systemd}
case "$SERVICE" in systemd | script) ;; *) echo "SERVICE must be systemd or script" >&2; exit 2 ;; esac
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
pkg=tesseract4dsm

./build/cargo.sh build --release
(cd ui-src && npm ci --no-fund --no-audit --silent && npm run build --silent)

# Models are downloaded once into a cache, from the pinned commit, and
# checked against the lock; tessdata_fast are int8 models, several times
# faster than tessdata_best on a CPU without SIMD.
cache="$here/.cache/tessdata/$commit"
mkdir -p "$cache"
for l in $langs; do
    f="$cache/$l.traineddata"
    if [ ! -s "$f" ]; then
        curl -sSfL --proto =https --proto-redir =https -o "$f.part" \
            "https://github.com/tesseract-ocr/tessdata_fast/raw/$commit/$l.traineddata"
        mv "$f.part" "$f"
    fi
    want=$(sed -n "s|^sha256 tessdata_fast/$l\.traineddata ||p" "$lock")
    got=$(sha256sum "$f" | cut -d' ' -f1)
    [ "$got" = "$want" ] || { echo "$f: SHA-256 is $got, expected $want" >&2; exit 1; }
done

stage="$here/target-spk"
find "$stage" -xdev -depth -mindepth 1 -delete 2>/dev/null || true
mkdir -p "$stage/root/bin" "$stage/root/share/tessdata" "$stage/root/ui/images" "$stage/spk"

install -m 755 target-musl/release/$pkg build/spk/bin/run-daemon "$stage/root/bin/"
strip "$stage/root/bin/$pkg"
for l in $langs; do cp "$cache/$l.traineddata" "$stage/root/share/tessdata/"; done
# Recorded in output PDFs, so a change of model set triggers re-OCR.
echo tessdata_fast >"$stage/root/share/tessdata/MODELS"
cp -r target-ui/. "$stage/root/ui/"
# Shown from the UI (Settings › About).
./build/run.sh ./build/notices.sh target-spk/root/ui/licenses.txt
cp LICENSE "$stage/root/ui/LICENSE.txt"
cp build/spk/ui/config build/spk/ui/app.js "$stage/root/ui/"
install -m 755 build/spk/ui/api.cgi "$stage/root/ui/"
cp build/spk/icons/icon_*.png "$stage/root/ui/images/"
tar -C "$stage/root" -czf "$stage/spk/package.tgz" .

cp -r build/spk/conf build/spk/scripts "$stage/spk/"
install -m 755 "build/spk/sss/$SERVICE" "$stage/spk/scripts/start-stop-status"
os_min_ver=7.0-40000
if [ "$SERVICE" = systemd ]; then
    cp -r build/spk/conf-systemd/. "$stage/spk/conf/"
    # The first DSM with the systemd-user-unit resource.
    os_min_ver=7.0-40761
fi
cp build/spk/icons/icon_64.png "$stage/spk/PACKAGE_ICON.PNG"
cp build/spk/icons/icon_256.png "$stage/spk/PACKAGE_ICON_256.PNG"
cat >"$stage/spk/INFO" <<EOF
package="$pkg"
version="$version-$BUILD"
os_min_ver="$os_min_ver"
arch="x86_64"
displayname="Tesseract OCR"
description="Adds a searchable text layer to scanned PDFs in watched folders, so Universal Search can find them. Pages keep their original images."
maintainer="Tommie Gannert"
maintainer_url="https://github.com/tommie/tesseract4dsm"
support_url="https://github.com/tommie/tesseract4dsm/issues"
dsmuidir="ui"
dsmappname="SYNO.SDS.$pkg.Application"
ctl_stop="yes"
thirdparty="yes"
checksum="$(md5sum "$stage/spk/package.tgz" | cut -d' ' -f1)"
EOF

mkdir -p dist
out="dist/${pkg}_x86_64-v1_$version-$BUILD.spk"
tar -C "$stage/spk" -cf "$out" INFO package.tgz scripts conf PACKAGE_ICON.PNG PACKAGE_ICON_256.PNG
ls -l "$out"

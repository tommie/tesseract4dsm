#!/bin/sh
# Builds dist/tesseract4dsm-<version>.spk.
#
# LANGS selects the bundled Tesseract models (tessdata_fast; "osd" is needed
# for page rotation). Each language is 1.5-4 MB.
#
# SERVICE selects how the daemon is run: "systemd" (a systemd user unit via
# the systemd-user-unit resource, DSM >= 7.0-40761; restarts on crash) or
# "script" (a plain background process managed by start-stop-status).
set -eu

here=$(cd "$(dirname "$0")/.." && pwd)
cd "$here"

LANGS=${LANGS:-"osd eng swe deu dan nor fin fra spa ita nld"}
BUILD=${BUILD:-1}
SERVICE=${SERVICE:-systemd}
case "$SERVICE" in systemd | script) ;; *) echo "SERVICE must be systemd or script" >&2; exit 2 ;; esac
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
pkg=tesseract4dsm

./build/cargo.sh build --release
(cd ui-src && npm ci --no-fund --no-audit --silent && npm run build --silent)

# Models are downloaded once into a cache; tessdata_fast are int8 models,
# several times faster than tessdata_best on a CPU without SIMD.
cache="$here/.cache/tessdata"
mkdir -p "$cache"
for l in $LANGS; do
    [ -s "$cache/$l.traineddata" ] && continue
    curl -sSfL -o "$cache/$l.traineddata.part" "https://github.com/tesseract-ocr/tessdata_fast/raw/main/$l.traineddata"
    mv "$cache/$l.traineddata.part" "$cache/$l.traineddata"
done

stage="$here/target-spk"
find "$stage" -xdev -depth -mindepth 1 -delete 2>/dev/null || true
mkdir -p "$stage/root/bin" "$stage/root/share/tessdata" "$stage/root/ui/images" "$stage/spk"

install -m 755 target-musl/release/$pkg build/spk/bin/run-daemon "$stage/root/bin/"
strip "$stage/root/bin/$pkg"
for l in $LANGS; do cp "$cache/$l.traineddata" "$stage/root/share/tessdata/"; done
# Recorded in output PDFs, so a change of model set triggers re-OCR.
echo tessdata_fast >"$stage/root/share/tessdata/MODELS"
cp -r target-ui/. "$stage/root/ui/"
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
dsmuidir="ui"
dsmappname="SYNO.SDS.$pkg.Application"
ctl_stop="yes"
thirdparty="yes"
checksum="$(md5sum "$stage/spk/package.tgz" | cut -d' ' -f1)"
EOF

mkdir -p dist
out="dist/$pkg-$version-$BUILD.spk"
tar -C "$stage/spk" -cf "$out" INFO package.tgz scripts conf PACKAGE_ICON.PNG PACKAGE_ICON_256.PNG
ls -l "$out"

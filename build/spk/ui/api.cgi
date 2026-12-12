#!/bin/sh
# DSM runs this for /webman/3rdparty/tesseract4dsm/api.cgi.
PKG=/var/packages/tesseract4dsm
exec "$PKG/target/bin/tesseract4dsm" cgi --var "$PKG/var" --tessdata "$PKG/target/share/tessdata"

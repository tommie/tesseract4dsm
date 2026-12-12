# tesseract4dsm

A Synology DSM 7 package that adds an invisible OCR text layer to scanned PDFs
dropped into watched folders, so DSM's Universal Search can index them. It
does what [ocrmypdf](https://github.com/ocrmypdf/OCRmyPDF) does in its default
mode, as a single static binary without Docker or Python.

## Behaviour

- Each configured input folder is watched with inotify, plus a periodic
  rescan (DSM allows only 8192 inotify watches per user, and events can be
  missed). A PDF is processed once its size and mtime have been stable for
  `settle_seconds`.
- Pages that are exactly one image (what scanners produce) are OCR'd with
  Tesseract. All other pages (existing text, vector content, unsupported
  image codecs such as JPEG 2000) are kept unchanged.
- The output is the original file byte for byte, followed by an incremental
  update that adds the text layer and, if Tesseract is confident, fixes
  `/Rotate`. Page images are never re-encoded or deskewed.
- Outputs record the OCR settings (program, Tesseract version, model set,
  languages, orientation) and the original's length in the document info
  (`/Tesseract4dsm`). Putting an output back into an input folder keeps it
  if the settings are unchanged, and otherwise OCRs the original again
  (the original bytes are a prefix of the output). If the file was edited
  after OCR, it is left alone.
- The OCR'd file goes to the output folder (which may contain `$YYYY`, `$YY`,
  `$MM`, `$DD` and `$TIME` from the file's arrival, and `$DOC_YYYY`,
  `$DOC_YY`, `$DOC_MM`, `$DOC_DD` from the document's date). A folder can
  also set an output file name template, e.g.
  `$DOC_YYYY-$DOC_MM-$DOC_DD $NAME` (`$NAME` is the original name).
- The arrival time comes, per folder, from the file's modification time
  (default), the PDF's creation date, or a date and time in the file name
  (`Scan_20250319_123045`, `2025-03-19 12.30`; year first only), the latter
  two falling back to the modification time. Scanners differ: the Brother
  MFC-J6920DW writes no PDF metadata, so only the modification time holds
  its scan time.
- The document date is the first date right after one of the configured
  labels (Settings › Document dates, per language, e.g. "Fakturadatum",
  "Invoice date"); dates after labels of other dates ("Due date") are never
  used. Only the labels of languages Tesseract recognized in the document
  apply. Without a labeled date, `$DOC_` placeholders use the arrival date:
  unlabeled dates are too often irrelevant to guess from. The original is moved to a
  backup folder or deleted. Failures go to `<input>/failed/`.

## OCR models

Settings › OCR models chooses between Tesseract's `tessdata_fast` (bundled),
`tessdata` ("Standard") and `tessdata_best`. The latter two are downloaded
on demand for the selected languages from the tesseract-ocr GitHub
repositories into `/var/packages/tesseract4dsm/var/models/`, using DSM's
curl; OCR uses the fast models until the download completes. Downloaded
model files not used for 400 days are deleted (their mtime records the
last use, refreshed daily while in use).

## Failures and debugging

- A file fails as a whole if any page fails, so no partly OCR'd output is
  written. It is moved to `<input>/failed/`; if that's impossible, it's
  recorded and skipped until it changes. Files that change while being
  processed are simply processed again.
- If the daemon dies, systemd restarts it and the job is marked interrupted.
  A file version interrupted twice is assumed to crash the daemon and goes
  to `failed/`.
- Each job's log (always at debug level: per-page image type, resolution,
  timings, confidence, orientation) is kept with the job and can be viewed
  or downloaded from its row. Logs are kept for the newest 200 jobs, at most
  30 days.
- The package log (`/var/packages/tesseract4dsm/var/daemon.log`) is shown on
  the Log tab. The daemon rotates it at 5 MB, keeping one old file.
  "Detailed logging" in Settings adds the debug detail to it.
- Failed and interrupted jobs have a Retry button.

## Design notes

- **CPU baseline.** The DS1513+ (Atom D2701) is x86-64-v1: no SSE4 or AVX.
  Everything is built for plain x86-64; Tesseract picks SIMD paths at runtime.
  (synOCR's ocrmypdf container dies with SIGILL there, most likely because
  NumPy ≥ 2.4 requires x86-64-v2.)
- **Runs as the package user** through a systemd user unit
  (`systemd-user-unit` resource, DSM ≥ 7.0-40761), which restarts it on
  crashes. `SERVICE=script ./build/spk.sh` builds a variant managed by
  `start-stop-status` alone.
- **UI.** A DSM app window (`build/spk/ui/app.js`) shows the Vue app from
  `ui-src/` in an iframe. Its API is the same binary run as a CGI; it only
  serves DSM administrators, checked through DSM's `authenticate.cgi`.
- **Static musl binary.** Built in Alpine (`build/Dockerfile`), so it does not
  depend on DSM's glibc (2.26 on DSM 7.1).
- **Images are decoded in Rust** (zune-jpeg, hayro-ccitt, hayro-jbig2), so
  Leptonica needs only zlib and libpng.
- **Speed on the DS1513+:** ~38 s per A4 page at 300 dpi with
  `swe+deu+eng` on one thread, ~12 s per page with 4 threads (~130 MB RAM
  per thread). Every extra language costs time; English alone is ~16 s.

## Building

Needs Docker, Node.js and curl.

```sh
./build/spk.sh             # -> dist/tesseract4dsm-<version>-<build>.spk
```

`LANGS="osd eng swe"` selects bundled languages (`tessdata_fast` models).

## Development

```sh
git config core.hooksPath .githooks   # pre-commit runs build/check.sh
./build/check.sh                      # rustfmt, clippy, tests, shellcheck, prettier, eslint, vue-tsc
./build/cargo.sh fmt && (cd ui-src && npm run format)   # fix formatting
```

`build/check.sh` takes a few seconds with warm caches. UI changes can be
tried on an installed package by copying `target-ui/` into
`/var/packages/tesseract4dsm/target/ui/` as the `tesseract4dsm` user.

For a quick test without DSM:

```sh
./build/cargo.sh build --release
target-musl/release/tesseract4dsm ocr --tessdata DIR --lang swe+eng in.pdf out.pdf
```

## TODO

- Pin model downloads to a repository commit and check SHA-256 sums
  (Tesseract parses them in C++); today they come over HTTPS from `main`.
- Files arriving while a long file is processed are only noticed after it.

- Ship third-party license notices (Tesseract and Leptonica, zlib, libpng,
  and the Rust crates) in the package.

## Installing

Install the SPK through Package Center (Manual Install). Then give the user
`tesseract4dsm` read/write permission on the shared folders you want it to
use (Control Panel › Shared Folder › Edit › Permissions › System internal
user), and configure folders in the app.

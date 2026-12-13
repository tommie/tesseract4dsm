# tesseract4dsm

A Synology DSM 7 package that adds an invisible OCR text layer to scanned PDFs
dropped into watched folders, so DSM's Universal Search can index them. It
does what [ocrmypdf](https://github.com/ocrmypdf/OCRmyPDF) does in its default
mode, as a single static binary without Docker or Python.

![The Status tab, processing a scan](docs/status.png)

## How it works

```mermaid
%%{init: {"themeCSS": ".edgeLabel p { padding: 2px 8px; } .labelBkg, .edgeLabel, .edgeLabel p { border-radius: 6px; }"}}%%
flowchart TD
    drop(["📄 A scan lands in an input folder"]) --> wait["⏳ Wait until it stops changing"]
    wait --> ours{"OCR'd before?"}
    ours -->|"no"| page
    ours -->|"other settings"| cut["✂️ Cut back to the original"]
    cut --> page
    ours -->|"same settings"| keep["Keep it as it is"]
    page["📃 Next page"] --> image{"A scanned image?"}
    image -->|"yes"| ocr["🔍 Tesseract reads it<br/>and finds which way is up"]
    image -->|"no"| asis["Leave it alone"]
    %% Declared before ocr --> more, so the layout puts it on the outside.
    ocr -.-> failed(["⚠️ On failure: to failed/"])
    ocr --> more{"More pages?"}
    asis --> more
    more -->|"yes"| page
    more -->|"no"| append["📎 Append the text layer<br/>after the original bytes"]
    append --> date{"📅 A labelled date,<br/>like “Invoice date”?"}
    keep --> date
    date -->|"yes: the document date"| name["Folder and name<br/>from the templates"]
    date -->|"no: the arrival date"| name
    name --> out(["✅ Written to the output folder"])
    out --> original{"The original?"}
    original -->|"Move"| backup["🗄️ Backup folder"]
    original -->|"Delete"| gone["🗑️ Deleted"]
    out -.-> search(["🔎 Universal Search finds the text"])
    classDef page fill:#e3f4e8,stroke:#4f9d69,color:#1f2d3d
    class page,image,ocr,asis,more page
```

## Installing

Needs DSM 7.0 or later on an Intel or AMD (x86-64) DiskStation; ARM models
aren't supported yet.

1. Download `tesseract4dsm_x86_64-v1_<version>-<build>.spk` from the
   [releases](https://github.com/tommie/tesseract4dsm/releases).
2. In Package Center, choose Manual Install and the file. DSM warns that the
   package is from a third-party developer: DSM 7 trusts only packages
   Synology distributes, and has no way to verify other publishers'
   signatures. To check the file yourself, compare it with the release's
   `SHA256SUMS`, or verify that this repository's release workflow built it:
   `gh attestation verify <file>.spk -R tommie/tesseract4dsm`.
3. Give the user `tesseract4dsm` read/write permission on the shared folders
   it should use (Control Panel › Shared Folder › Edit › Permissions ›
   System internal user).
4. Open Tesseract OCR from the main menu, create a folder under Folders, and
   drop a scanned PDF into its input folder.

## Using it

![The Folders tab](docs/folders.png)

- **Folders** pairs input folders with output folders. Scans arriving in an
  input folder are OCR'd and written to its output folder, optionally under
  a name and in subfolders made from the scan's or the document's date; the
  original is moved to a backup folder or deleted.
- **Settings** chooses the languages your documents use (each extra language
  makes OCR slower), the labels that precede a document's date, the model
  set, and how many pages are processed at once.
- **Status** shows the file being processed, the files waiting, and the
  history, with each run's log. Retry on a failed file is a shortcut for
  moving it from `failed/` back into its input folder.
- **Log** shows the package's log.

![The Settings tab](docs/settings.png)

## Behaviour

- Each configured input folder is watched with inotify, plus a periodic
  rescan (DSM allows only 8,192 inotify watches per user, and events can be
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
  backup folder or deleted. Failures go to `<input>/failed/`; the name of
  that folder is a setting (Settings › Processing), the same for all input
  folders.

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
- Failed and interrupted jobs have a Retry button, once per job. For a failed
  file it is a shortcut for moving the file from `failed/` back into the
  input folder; an interrupted file is still there and is processed again.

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

## Building

Needs Docker, Node.js and curl.

```sh
./build/spk.sh             # -> dist/tesseract4dsm_x86_64-v1_<version>-<build>.spk
```

The name carries the x86-64 ISA level: v1 is the baseline every x86-64 CPU
runs. The build number is the number of commits, so each build of
main is newer to DSM than the previous ones; `BUILD=n` overrides it. The package also contains the third-party notices
(`build/notices.sh`, shown under Settings › About).

The offered languages are those in `build/models.lock`, which pins each
model repository's commit and every model file's SHA-256; the build and the
daemon refuse files that don't match. `tools/pin-models [languages ...]`
moves the pins to the newest commits, or changes the languages.

## Releasing

Releases are made by the Release workflow (Actions › Release › Run
workflow), from main, after testing the CI-built package (the `spk`
artifact of a CI run) on a DiskStation:

- The version is `X.Y.Z`, or `+0.1.0` etc. relative to the latest release.
  The Unreleased section of `CHANGELOG.md` becomes the version's, and the
  crate's version is set (`tools/set-version`); both are committed, tagged
  and pushed.
- The package, `SHA256SUMS` and a build provenance attestation are attached
  to a GitHub release, with the version's section as the notes.
- Without a version, the newest version in `CHANGELOG.md` is built and
  released again, e.g. after a failed build.

Note changes under Unreleased in `CHANGELOG.md` as they are made
([Keep a Changelog](https://keepachangelog.com/en/1.0.0/)).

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

- Files arriving while a long file is processed are only noticed after it.
- Packages for ARM64 DiskStations (aarch64 musl builds), and possibly an
  x86-64-v3 (AVX2) package if measurements show a gain worth a second
  package; Tesseract already picks AVX2/FMA code at runtime.

## License

Apache License 2.0, see [LICENSE](LICENSE). The package includes
third-party software under their own licenses, listed in the package's
`licenses.txt` (Settings › About).

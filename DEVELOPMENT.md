# Developing tesseract4dsm

How the package works inside, and how to build, test and release it. For
using it, see the [README](README.md).

## Contributing

Pull requests are welcome. LLMs and coding assistants are great tools, but
their output needs review by someone who understands it: please read and
test what you submit, and be ready to explain why it is the way it is.

## Design

- **One static binary.** The daemon, the UI's API and a command-line OCR
  tool are one Rust binary, linked statically against musl, Tesseract and
  Leptonica in Alpine (`build/Dockerfile`). It doesn't depend on DSM's
  libraries (glibc 2.26 on DSM 7.1), Docker or Python.
- **CPU baseline.** Everything is built for plain x86-64 (x86-64-v1, no
  SSE4 or AVX), so it runs on older Atoms such as the DS1513+'s D2701.
  Tesseract picks SIMD code paths at runtime. The package name carries the
  level (`x86_64-v1`), so packages for other levels can sit next to it.
- **Output.** The output is the original PDF byte for byte, followed by an
  incremental update that adds the text layer as an invisible Form XObject
  per page and, if Tesseract is confident, a new `/Rotate`. Page images are
  never re-encoded. Only pages that are exactly one image are OCR'd;
  anything else (text, vector content, JPEG 2000 images) is kept.
- **Stamp.** The document info gets `/Tesseract4dsm`: the OCR settings
  (program and Tesseract versions, model set, languages, orientation) and
  the original's length. An output put back into an input folder is kept if
  the settings match, cut back to its original and OCR'd again if not, and
  left alone if it was edited after OCR.
- **Images are decoded in Rust** (zune-jpeg, hayro-ccitt, hayro-jbig2), with
  size limits, so Leptonica needs only zlib and libpng. Input files are
  limited to 512 MB.
- **Watching.** Input folders are watched with inotify, plus a periodic
  rescan, since inotify events can be missed and DSM allows only 8,192
  watches per user. A file is processed once its size and mtime have been
  unchanged for `settle_seconds`. Files and folders are never followed
  through symbolic links, since other users can write to shared folders.
  The daemon also polls `/proc/self/mountinfo`, which reports every mount
  and unmount, so a folder on an encrypted shared folder is watched as soon
  as a user mounts it, and a watch left on a mount point's underlying
  directory is moved to the mounted one.
- **Document date.** The first date right after a configured label, using
  only the labels of languages Tesseract recognized in the document. Dates
  without a label are not used.
- **Service.** The daemon runs as the package user through a systemd user
  unit (the `systemd-user-unit` resource, DSM 7.0-40761 or later), which
  restarts it if it crashes, at a low CPU and I/O priority.
  `SERVICE=script ./build/spk.sh` builds a variant managed by
  `start-stop-status` alone.
- **Crashes.** A job running when the daemon died is marked interrupted. A
  file version interrupted twice is assumed to crash the daemon and goes to
  the failed folder.
- **UI.** A DSM app window (`build/spk/ui/app.js`) shows the Vue app from
  `ui-src/` in an iframe. Its API is the same binary run as a CGI; it only
  serves DSM administrators, checked through DSM's `authenticate.cgi`, and
  requires DSM's CSRF token. The UI uses DSM's own checkbox and radio
  images, served by DSM.
- **Storage.** Jobs and their logs are in SQLite under
  `/var/packages/tesseract4dsm/var/`; logs are kept for the newest 200 jobs,
  at most 30 days. The package log (`daemon.log`) is rotated at 5 MB.
- **Models.** `tessdata_fast` is bundled; `tessdata` and `tessdata_best` are
  downloaded with DSM's curl into `var/models/`. A downloaded model's mtime
  records its last use, refreshed daily, and models unused for 400 days are
  deleted.

## Building

Needs Docker, Node.js and curl.

```sh
./build/spk.sh             # -> dist/tesseract4dsm_x86_64-v1_<version>-<build>.spk
```

The build number is the number of commits, so each build of main is newer
to DSM than the previous ones; `BUILD=n` overrides it. The package includes
the third-party notices (`build/notices.sh`); the C libraries' license
texts in `build/licenses/` must match the versions in the build image.

The offered languages are those in `build/models.lock`, which pins each
model repository's commit and every model file's SHA-256; the build and the
daemon refuse files that don't match. `tools/pin-models [languages ...]`
moves the pins to the newest commits, or changes the languages.

## Development

```sh
git config core.hooksPath .githooks   # pre-commit runs build/check.sh
./build/check.sh                      # rustfmt, clippy, tests, shellcheck, prettier, eslint, vue-tsc
./build/cargo.sh fmt && (cd ui-src && npm run format)   # fix formatting
```

UI changes can be tried on an installed package by copying `target-ui/` into
`/var/packages/tesseract4dsm/target/ui/` as the `tesseract4dsm` user.

For a quick test without DSM:

```sh
./build/cargo.sh build --release
target-musl/release/tesseract4dsm ocr --tessdata DIR --lang swe+eng in.pdf out.pdf
```

## Releasing

Note changes under Unreleased in `CHANGELOG.md` as they are made
([Keep a Changelog](https://keepachangelog.com/en/1.0.0/)).

Releases are made by the Release workflow (Actions › Release › Run
workflow), from main, after testing the CI-built package (the `spk`
artifact of a CI run) on a DiskStation:

- The version is `X.Y.Z`, or `+0.1.0` etc. relative to the latest release.
  The Unreleased section of `CHANGELOG.md` becomes the version's, and the
  crate's version is set (`tools/set-version`); both are committed, tagged
  and pushed.
- The package, `SHA256SUMS` and a build provenance attestation are attached
  to a GitHub release, with the version's section as the notes. DSM 7 has
  no way to check third-party signatures, so the attestation is how users
  can verify a download.
- Without a version, the newest version in `CHANGELOG.md` is built and
  released again, e.g. after a failed build.

## TODO

- Files arriving while a long file is processed are only noticed after it.
- Packages for ARM64 DiskStations (aarch64 musl builds), and possibly an
  x86-64-v3 (AVX2) package if measurements show a gain worth a second
  package; Tesseract already picks AVX2/FMA code at runtime.

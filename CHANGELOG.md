# Changelog
All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

## [v0.4.1] - 2026-12-19

### Changed
- An input folder that isn't there, e.g. on an encrypted shared folder that is mounted after a reboot, is watched as soon as it's mounted, instead of at the next rescan, and Status says it will be.

## [v0.4.0] - 2026-12-13

### Added
- Statistics to share, if you want: Settings › About › Share statistics shows the hardware, the settings and counts since the last share, and opens a GitHub issue with them filled in, for you to post. Nothing is sent from the DiskStation. Status offers it once a year.

## [v0.3.0] - 2026-12-13

### Added
- The name of the folder for failed files, inside each input folder, is a setting (Settings › Processing); it was always "failed".
- A setup wizard on first use: the languages (starting with English and DSM's own language), how many pages to process at once, and optionally a first folder, with input, output and originals folders proposed inside a base folder.

### Changed
- A new install processes one page fewer at once than the CPU has threads, instead of 2.
- In Settings › Document dates, the languages line up with their text boxes.
- New folders delete the originals by default, since each output contains its original unchanged; they can still be moved to a folder instead.
- The used languages can be reordered by dragging, or with Alt+arrow keys; Tesseract tries the first one first.

## [v0.2.1] - 2026-12-12

### Changed
- The active tab is marked with a caret below it, as in DSM's own apps, instead of an underline.
- Checkboxes and radio buttons look like DSM's own, using DSM's images.
- The model choices' descriptions are on their own lines, below each model's name.

## [v0.2.0] - 2026-12-12

### Added
- A DSM 7 package (x86-64, DSM 7.0 or later) adding an invisible OCR text layer to scanned PDFs in watched folders, so Universal Search finds their text. Each output is the original file byte for byte plus an incremental update with the text, so page images are never re-encoded. It runs Tesseract 5.5 as one static binary, without Docker or Python, also on CPUs without SSE4 or AVX, e.g. the Atom in the DS1513+.
- Folders: each input folder has an output folder, whose path can contain the arrival date (`$YYYY`, `$MM`, …) or the document's date (`$DOC_YYYY`, …), an optional file name template (`$NAME`, `$TIME` and the dates), where the arrival time comes from (the file's modification time, the PDF's creation date, or a date in its name), and whether the original is moved to a backup folder or deleted. Files that can't be processed go to `failed/` in the input folder.
- The document date is the date after a label such as "Invoice date", per language, with built-in labels for the bundled languages; dates after labels of other dates, such as "Due date", are never used.
- Only pages that are a single scanned image are OCR'd; other pages are kept as they are. Page orientation (`/Rotate`) is adjusted when Tesseract is confident.
- Outputs record the OCR settings. An output put back into an input folder is kept if the settings are the same, and otherwise OCR'd again from the original it contains.
- Settings: languages (Danish, Dutch, English, Finnish, French, German, Italian, Norwegian, Spanish, Swedish), the model set (Fast, bundled; Standard and Best, downloaded on demand and deleted after 400 days unused), page orientation, parallelism and timing.
- Status: the file being processed and its progress, the waiting files, and the processed files' history, with each run's log, retrying failed files, paging and clearing. The Log tab shows the package's log.
- OCR runs at a low CPU and disk priority, so file sharing and DSM stay responsive.

### Security
- The UI's API requires an administrator's DSM session and its CSRF token.
- Files in watched folders are never followed through symbolic links, and folders that resolve through one are refused, since other users can write to shared folders. Input files are limited to 512 MB, and decoding hostile PDFs is bounded in memory.
- Model downloads are pinned to commits of the tesseract-ocr repositories and checked against SHA-256 sums.


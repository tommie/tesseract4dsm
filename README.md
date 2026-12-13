# tesseract4dsm

Makes scanned PDFs on a Synology DiskStation searchable. Drop scans into a
folder, and they come out as the same PDFs with an invisible text layer, so
Universal Search finds them by their text, and PDF viewers can search and
copy it. The text is read by [Tesseract](https://github.com/tesseract-ocr/tesseract).

![The Status tab, processing a scan](docs/status.png)

## Status

Beta. The author uses it for their own scans, on a DS1513+ with DSM 7.1,
which is also the only model it has been tested on. Settings and behaviour
may still change between versions; see the [changelog](CHANGELOG.md).

If you run it on another model or DSM version, please tell how it went in a
[discussion](https://github.com/tommie/tesseract4dsm/discussions/new?category=show-and-tell),
even if it just works: that's the only way to learn which models it works on.
Settings › About › Share statistics fills in a report of the hardware,
settings and speed for you to post. Contributions
are welcome too; [DEVELOPMENT.md](DEVELOPMENT.md) explains how to build and
test it, and ARM64 support is a good place to start.

## Installing

Needs DSM 7.0 or later on an Intel or AMD (x86-64) DiskStation.

1. Download the `.spk` file from the
   [latest release](https://github.com/tommie/tesseract4dsm/releases/latest).
2. In Package Center, choose Manual Install and the file. DSM warns that the
   package comes from a third-party developer, as it does for every package
   Synology doesn't distribute.
3. Give the user `tesseract4dsm` read/write permission on the shared folders
   it should use: Control Panel › Shared Folder › Edit › Permissions, and
   choose System internal user.
4. Open Tesseract OCR from the main menu. The first time, a short setup asks
   for the languages of your documents and, optionally, a folder to watch.

To check a download, compare it with the release's `SHA256SUMS`, or verify
that this repository built it with
`gh attestation verify <file>.spk -R tommie/tesseract4dsm`.

## Using it

### Folders

![The Folders tab](docs/folders.png)

Each folder has an **input** folder that is watched for scans, and an
**output** folder where the searchable PDFs go. Once a scan has been
processed, its **original** is deleted or moved to a folder of your choice.
Nothing is lost by deleting it: the output contains the original file
unchanged.

The output folder and the file name can contain placeholders, e.g. an
output folder `/volume1/documents/$DOC_YYYY` and a file name
`$DOC_YYYY-$DOC_MM-$DOC_DD $NAME`:

| Placeholder | Is replaced by |
|---|---|
| `$DOC_YYYY`, `$DOC_YY`, `$DOC_MM`, `$DOC_DD` | The document's date (see Settings), or else the arrival date |
| `$YYYY`, `$YY`, `$MM`, `$DD` | The date the scan arrived |
| `$TIME` | The time the scan arrived |
| `$NAME` | The scan's own file name |

The arrival time is when the file was last modified, unless you choose the
PDF's creation date or a date and time in the file name (such as
`Scan_20250319_123045`).

### Settings

![The Settings tab](docs/settings.png)

- **Languages:** the languages your documents are in. Each extra language
  makes OCR slower. Tesseract tries the first one first, so drag the most
  common one there.
- **Document dates:** the document's date is the date after one of these
  labels, such as "Invoice date". Dates after the other labels, such as
  "Due date", are never used. You can add labels for each language.
- **OCR models:** Fast is included. Standard and Best are downloaded from
  the [tesseract-ocr](https://github.com/tesseract-ocr) repositories when
  chosen, and deleted if unused for 400 days. Until a download is done,
  Fast is used.
- **Processing:** whether to turn sideways pages upright, how many pages to
  process at once, how long a file must be unchanged before it's processed,
  and the name of the folder for files that couldn't be processed.

### Status and Log

**Status** shows the file being processed, the files waiting, and the files
processed so far, each with its log. **Log** shows the package's own log.

## What happens to a scan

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

- Only pages that are a scanned image get a text layer. Pages that already
  have text are left as they are.
- The scanned images are never changed: the text layer is added after the
  original file, which stays intact inside the output.
- An output put back into an input folder is OCR'd again from its original
  if the settings have changed since, and otherwise left as it is.

## When something goes wrong

A file that can't be processed is moved to the folder for failed files
inside its input folder, `failed` unless you've renamed it. Its row on the
Status tab says why, and has its log. **Retry** moves it back into the input
folder to be processed again; moving it back yourself does the same.

To [report a problem](https://github.com/tommie/tesseract4dsm/issues/new/choose),
include the file's log (click its row on the Status tab, then Download log)
and the Log tab's content; they usually tell what happened. Settings › Processing › Detailed logging
adds more detail to the Log tab.

## License

Apache License 2.0, see [LICENSE](LICENSE). The package includes other
software under its own licenses, listed under Settings › About.

Building, releasing and how it works inside: see [DEVELOPMENT.md](DEVELOPMENT.md).

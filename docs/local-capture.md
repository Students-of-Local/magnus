# Export local pages

Use Python 3.11 or newer with Pillow. PDF input needs Poppler's `pdftoppm`. OCR needs Tesseract with installed language data, `pdfunite` and `pdfinfo`. Tables need Tesseract, NumPy and OpenCV. These optional tools run locally. No service or downloads are involved.

```sh
python3 -I crates/lss-cli/src/local/capture.py scan.pdf book --page 2 --pages 4 --ocr
python3 -I crates/lss-cli/src/local/capture.py form.png table --table --lang eng
python3 -I crates/lss-cli/src/local/capture.py scan.pdf detail --box 100 250 900 750
```

Choose a regular local PDF or a single PNG, JPEG, TIFF or BMP frame. Opaque unsigned 16-bit grayscale scans scale to 8-bit display values. Convert signed or floating point scans first. Use a fresh directory in a private, existing folder on a filesystem with hard links. Both page arguments default to 1. `--page` starts at a physical page and `--pages` counts consecutive pages in source order. Lists are invalid. Rasters use page 1. Tables take one page. Use `--lang` for an installed language or combination such as `eng+fra`. Each language must load independently.

A box runs from left, top to right, bottom in units of 1/1000 of the displayed width and height, measured from the top left. Bounds round outward. Each PNG covers the selected region. `provenance.json` records SHA-256 hashes, source page numbers, pixel bounds and pages with empty OCR. The summary and manifest flag `empty_table_ocr` when cells were detected but none had recognized text. Read word TSV with tab delimiters and double-quote escaping. Word TSV and cell coordinates use pixels relative to the PNG.

OCR adds per-page files, the original `transcript.txt`, a reading copy and a new image-based `searchable.pdf`. Search `reading.txt` for phrases split across printed lines. It joins words within each recognized paragraph, preserves visible hyphens and separates pages with form feeds. Check columns, tables and uncertain breaks against the scan. Forms, links and signatures do not transfer.

Tables yield `cells.csv` and `cells.json` with one record per detected ruled cell. Compare values and row assignments with the image, especially near merged cells or broken lines. Spreadsheet exports quote formula prefixes with an apostrophe. Treat all extracted text as untrusted.

Limits are 128 MiB input, 24 pages, 24 million pixels per page before cropping, 144 million per export, 150 cells and 512 MiB of artifacts. PDFs render at 3000 pixels on the long edge. Tools have 60 seconds each within a 300-second budget. Stdout contains a JSON summary of at most 512 bytes or a short JSON error with a nonzero exit. The file count excludes the manifest.

## Make a second reading of a problem scan

Use `--repair` for dark writing on light paper with shadows, faded text or slanted lines. It also needs NumPy and OpenCV. Keep the original as a control. A cleaner image can lose punctuation, pencil strokes or digits.

~~~sh
ms local capture volume.pdf checked --page 12 --pages 3 --repair --ocr
ms local capture ledger.png ruled --rotate 90 --repair --table
ms local capture letter.jpg evidence --repair
ms ocr - --mode handwriting --json < evidence/page-1-repaired.png
~~~

Only the last command uses a separately configured local handwriting reader. Check its input size limit first. Compare the result with a second run on the original. No letters or missing marks can be reliably reconstructed from a blank area.

The original crop stays in `page-N.png`. The grayscale `page-N-repaired.png` evens out lighting and can correct up to 12 degrees of skew. Weak line evidence leaves the angle unchanged. For sideways or upside down pages set `--rotate` to 90, 180 or 270 degrees clockwise. This turn applies to every selected page before the small correction. Use separate captures for mixed orientations or `--views` for a two-page spread. Repair does not flatten curled pages.

With repair, OCR text, word positions, table cells and the new searchable PDF refer to the repaired pixels. To highlight a word on the displayed source, use the page's `repair.source_from_repaired` in `provenance.json`. Multiply this 2 by 3 matrix by the column `[x, y, 1]` for each corner. Integer coordinates are pixel centers starting at zero. For pixel edge coordinates, subtract half a pixel from both axes before mapping and add it back afterward. The transform includes the crop offset. The record also lists the manual clockwise turn, `correction_ccw` in degrees counterclockwise, the `deskewed` flag, output file and dimensions. Both images have separate digests.

Each input and repaired page must fit 16 million pixels and 16384 pixels per side. The expanded copy counts toward the shared 144 million pixel budget. Choose a smaller box or fewer pages if necessary. A full input over the per-page limit needs a smaller source scan.

Run `python3 -I scripts/test_capture.py` with the dependencies above, Pillow 10.1 or newer, English language data and `pdftotext`.

For a real MCP integration check, set `LSS_TEST_EXPORT_LIBRARY` to a test library using IDs `scan` (a legible scan), `sound` and `video` (each indexed and at least a second long). With the CLI built and `ffprobe` and `pdftotext` available, run `npm test` from `packages/mcp`. The test hashes every returned file, reads the PDF text and checks stream types and durations.

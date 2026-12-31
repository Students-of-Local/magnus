# Inspect local data and calculate with one variable

Use Python 3.11 or newer. Python source inspection uses the standard library. CSV needs NumPy. STL topology inspection also needs trimesh and SciPy. Symbolic operations need SymPy. Choose interpreters with those packages already available. The programs make no network requests or installations.

```sh
python3 -I crates/lss-cli/src/local/inspect_data.py csv samples.csv temperature
python3 -I crates/lss-cli/src/local/inspect_data.py python sample.py
python3 -I crates/lss-cli/src/local/inspect_data.py stl part.stl --near 6 2 0
python3 -I crates/lss-cli/src/local/calculus.py diff 'sin(x**2)'
python3 -I crates/lss-cli/src/local/calculus.py integrate 'x**2 * sin(x)'
python3 -I crates/lss-cli/src/local/calculus.py series 'exp(x)'
python3 -I crates/lss-cli/src/local/calculus.py factor 'x**2 - 1'
python3 -I scripts/test_analysis.py
```

For separate environments, run the test with the inspection interpreter and pass the SymPy interpreter path as its only argument.

## Interpreting the results

File inspection returns a SHA-256 digest and a JSON result. Select a regular file up to 32 MiB. The final path component cannot be a symbolic link.

* CSV accepts up to a million rectangular UTF-8 records with a unique selected header. Supply at least two finite measurements of magnitude at most 10^100. Blank cells count as missing. A null robust score indicates zero scale or overflow. The least squares slope uses one-based record positions after the header, including gaps. A quoted newline stays in its record. Values 1, blank and 5 give slope 2. Up to 30 candidates exceed 3.5 times the scaled median absolute deviation from the median. Zero MAD uses the scaled interquartile range, then flags every deviation if both vanish.
* Python parses and compiles up to 2,000,000 bytes of UTF-8 source to check syntax and statement context without importing or executing it. Review the first 100 findings for syntax, mutable defaults, repeated definitions or statements after a jump. Lines and columns start at one. AST columns count UTF-8 bytes.
* STL accepts up to 400,000 triangles and coordinates of magnitude at most one billion. It merges exactly equal vertices, reports topology, and lists bounds for the 20 largest face-connected components and up to 20 problematic edges. Faces sharing an edge belong to the same component, even if more than two meet there. Optional `--near` returns a nearest point, distance and zero-based triangle index in file order. Distances use the file's units.

Expressions use real `x`, integers through 100000, parentheses, `+ - * /`, literal powers `**0` through `**10`, and single-argument `sin cos exp log sqrt`. Input is limited to 160 ASCII characters and 54 syntax tree nodes. Nested powers multiply a weight starting at one by their exponents (minimum one). Each function triples it. The maximum is 100. Series expand at zero through degree six. Integration differentiates the result and checks that the difference simplifies to zero. Check domains at singularities and add an independent constant on each interval.

Watchdogs allow 15 seconds for inspection and 10 for math. On Unix, a blocked native operation can prevent the normal JSON timeout response. The operating system then terminates the process with SIGALRM. On systems without SIGALRM, the timer waits until Python can run its callback. Linux also limits address space to 1536 MiB. Inspection JSON is capped at 16 KiB and each symbolic expression at 4096 characters. Invalid requests produce a short JSON error and exit status 2.

## Locate records and inspect stored samples

Use `ms local inspect` on one authorized regular file at a time. These modes keep the existing 32 MiB input limit, 15 second timeout, input SHA-256 and 16 KiB output limit. They never execute the file. Keep inputs, hashes and results private. Arguments may appear in process listings or shell history. Use public search terms only.

~~~sh
ms local inspect bytes sample.bin hex 4141
ms local inspect bytes sample.bin base64 QUE=
ms local inspect bytes sample.bin utf8 marker
ms local inspect asm example.s mov
ms local inspect fasta records.fa
ms local inspect fasta records.fa sample2
ms local inspect nifti volume.nii 3
ms local inspect dicom image.dcm 1
~~~

- Byte search returns zero-based offsets including overlaps. Supply UTF-8 text, compact hex or canonical padded standard Base64 for up to 1,024 bytes. It decodes the query only.
- Assembly matches a mnemonic at the start of a UTF-8 line after optional whitespace and a single optional label ending in a colon. Case is ignored. Inline block comments, macros, prefixes and disassembly listings can mislead it. It does no disassembly.
- FASTA reports a nucleotide record inventory or matches an exact case-sensitive first token after `>`. It accepts IUPAC nucleotide letters, with no gaps, comments or empty records. Only positions and lengths are returned. Line and record numbers start at one. Both text formats allow up to two million lines of at most 1 MiB each. All three location modes return the first 64 matches and `more`.
- Medical image inspection checks stored integer ranges and whether every stored value in one plane is identical. Select a one-based plane, default 1. Shape is rows, columns and count. No identifiers, pixels, scaling, orientation correction, windowing, clinical interpretation or diagnosis. Use de-identified research files and verify with the originating viewer.
- NIfTI accepts uncompressed single-file NIfTI-1 3D volumes in either byte order with signed or unsigned 8 or 16 bit samples, an aligned offset, a zero extension flag and no trailing data. Plane selects the third axis. See the [header fields](https://nifti.nimh.nih.gov/nifti-1/documentation/nifti1fields.html).
- DICOM requires optional pydicom (tested with 3.0.2). Use `LSS_LOCAL_PYTHON` to select an environment that already has it. Only a subset of [Part 10](https://dicom.nema.org/medical/dicom/current/output/chtml/part10/chapter_7.html) files works. Explicit VR Little Endian, MR, DX or CR, monochrome, full-width 8 or 16 bit integers, version 1 file metadata with required identifiers and matching image storage class, fewer than 10,000 ordered elements with defined lengths, pixel data last. Compressed images and partial-width samples fail. For a synthetic check run `python3 -I scripts/test_imaging.py target/debug/lss` with that environment.

## Search raw bytes in any file

Pipe a finite binary stream to either CLI. This native command works offline, including on inputs larger than the 32 MiB limit for `local inspect bytes`. It never runs the input. Examples use a shell with binary redirection.

```sh
ms bytes hex '50 4b 03 04' < parts.3mf
ms bytes utf16le "Drawing" --limit 3 < catalog.dat
ms bytes u32le 1200 --from 80 --to 84 < model.stl
ms bytes view 0x50 --length 4 < model.stl
```

- Use `hex` with compact digits or single spaces between octets, `utf8`, `utf16le`, `utf16be`, or unsigned `u16le`, `u16be`, `u32le`, `u32be`, `u64le`, `u64be`. Text matches its exact encoding without an added byte order mark. Numbers use decimal or a `0x` prefix.
- Search patterns span 1 to 4,096 bytes. Each zero-based `offsets` entry starts a match of `width` bytes. Overlaps count. A match must fit within the selected interval, from `--from` inclusive to `--to` exclusive. The default is the whole input. An explicit end past EOF fails.
- Request 1 to 64 hits with `--limit` (default 10). If `more` is true, repeat with `--from` set to `next_from` and `--expect` set to the first response's `sha256`. Use the same digest with `view OFFSET --length N` to read exactly 1 to 4,096 bytes as hex. Every request reads and hashes the complete input, even for short views.
- A signature alone cannot identify a file. The third example checks a possible binary STL triangle count. Confirm the format and the length separately. Keep sensitive values out of shell history and process arguments. Treat decoded bytes as untrusted data.

## Decode fields in one pass

Use `ms bytes fields` when you know a layout. The input can be a pipe. For a binary STL, read the face count, first stored normal and five low bits of the first attribute together.

~~~sh
ms bytes fields '80:u32le,84:f32le,88:f32le,92:f32le,132:u16le:0:5' < part.stl
~~~

Supply up to 64 comma-separated `OFFSET:TYPE` requests without spaces, up to 4096 bytes in total. Offsets count bytes from 0 and can be unaligned, repeated or out of order. Use decimal or `0x` hexadecimal numbers. The result preserves request order and the complete original hex for each field. Pass `--expect` with a trusted whole-stream SHA-256 to check the input. A short or failed read rejects the entire result.

- Use `u8` or `i8` for a single byte. For unsigned or signed two's complement integers use `u16`, `i16`, `u32`, `i32`, `u64` or `i64` with a required `le` or `be` suffix. Use `f32le`, `f32be`, `f64le` or `f64be` for IEEE 754.
- Unsigned fields can add `:LSB:WIDTH`. Bit 0 is the least significant bit of the decoded integer in either byte order. The selection must fit entirely in that field and include at least one bit.
- Read `value` as a string. This preserves large integers in JavaScript. Floats use decimal strings, including signed zero, or `NaN`, `inf` and `-inf`. Use the original hex to distinguish NaN encodings. Interpretations depend on the chosen layout.

## Search for several values in one pass

Send one JSON array line, then the original binary stream. This example uses a public file marker and a label. An agent handling private values can write the header directly to the child's stdin to keep search text out of process arguments.

Run this in Bash. Release the result only if the producer and reader both succeed.

```bash
(
  set -o pipefail
  result=$({
    printf '%s\n' '[{"encoding":"hex","value":"67 6c 54 46","to":4},{"encoding":"utf8","value":"wheel"}]' &&
    cat model.glb
  } | ms bytes batch --limit 2) || exit 1
  printf '%s\n' "$result"
)
```

- Use 1 to 64 rows, each with a search `encoding`, a string `value` and optional integer offsets `from` (inclusive) and `to` (exclusive). Use the lower-case encoding names from `ms bytes --help`. The header, including LF or CRLF, must fit in 65,536 bytes.
- The size, hash and zero-based offsets cover only the bytes after the header. `results` follows request order, even for duplicates. The same limit applies separately to each row (default 4, maximum 16). Keep the same `to` and use that row's `next_from` as its next `from` when `more` is true.
- Supply `--expect SHA256` for a known file or a second page. A clean end of input counts as complete unless the hash or an explicit range detects truncation. A bad row or read error fails the whole request.

## Filter fixed-width binary records

Use this when you know the layout. For a binary STL with a standard 84-byte header and 50-byte faces, find faces whose low five attribute bits equal 21 and whose first vertex has an X coordinate from 0 through 2.

```sh
ms bytes records '48:u16le:0:5=21,12:f32le=0..2' --stride 50 --from 84 < part.stl
```

- Supply a stride of 1 to 65,536 bytes. The first record begins at `--from` (default zero). Stop before `--to` (default end of file). Set the end explicitly to exclude a trailer. A partial record, out-of-range field or short file fails the request. This reads the layout you give it. Check the format and declared count first.
- All 1 to 8 conditions must match the same record. Use the field syntax above with a byte offset **within** each record. Append `=value` or an inclusive `=min..max`. Use decimal integers or unsigned `0x` values. Finite float bounds round directly to the field precision. Both signs of zero compare equal. Stored infinities and NaNs never match. Keep the expression within 4,096 bytes. Command arguments can appear in process lists and history.
- Each offset is the absolute starting byte of a matching record. Ask for 1 to 64 hits with `--limit` (default 10). When `more` is true, use `next_from` as the new `--from`. Keep the end, stride, expression and original file, and add `--expect` with the original SHA-256. To inspect a hit at byte 184, run `ms bytes fields '196:f32le,232:u16le' --expect "$digest" < part.stl` with that digest.

## Find an STL facet

Use binary stdin with Python 3.11 or newer. The standard library is enough for this route. Use `local inspect stl` for topology and nearest points.

~~~sh
ms local mesh stl --box -1 -1 0 1 1 2 --limit 3 < part.stl
ms local mesh stl --face 7 < part.stl
ms local mesh stl --at 384 < part.stl
~~~

With no filter you get the first eight facets. Choose one filter. `--face` counts from 1 across all solids. `--at` finds the record containing a decimal byte offset from 0. `--box` takes minimum x, y, z then maximum x, y, z in stored coordinates. The intersection test includes edge contact and crossings even with all three vertices outside. Projections use exact integers after decoding binary floats or converting decimal text to double precision. STL supplies no standard unit. Check the evidence before using it for measurements or manufacturing.

Each hit has the original normal, vertices, solid number, byte offset and length. Text ranges run from the beginning of the facet line through the endfacet line including indentation and line endings. A binary hit is exactly 50 bytes with the final two bytes reported as an unsigned attribute. Binary size takes priority over header text. A single trailing LF or CRLF is counted separately. Use the SHA-256 to confirm every page came from the same file. Continue with `--after` and the returned `next` while `more` is true. The total `matched` includes earlier pages.

The reader checks the full file before returning a page. Limits are 128 MiB, two million facets, 4096 bytes per text line, 512 UTF-8 bytes per printable name, absolute numeric values through one billion, 1 to 32 hits and 32 KiB of JSON. For a text exporter that changes a solid's name on its closing line, `--recover-labels` keeps the opening label and reports the number of disagreements and both line offsets of the first one. Treat the label as disputed.

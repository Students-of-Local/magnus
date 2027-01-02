# Build a dataset you can check

Use `ms collect` (or `lss collect`) to turn an approved export into one JSON object per line. Collection runs offline on Unix with Python 3.11+ and its standard library. It reads a blocking stdin stream and refuses nonblocking pipes. Search and crawl producers can use the network. Choose a trusted Python with LSS_LOCAL_PYTHON if needed.

## Start with a local export

```bash
umask 077
mkdir -m 700 study
printf 'id,title\n001,"Café, Tokyo"\n002,Atlas\n' |
  ms collect study/books.jsonl --format csv --source catalog --expect 2
```

Read the JSON receipt on stdout. Check the exit status, read and written counts, duplicates_removed and partial. Save the receipt separately. To verify your file, compare its SHA-256 with output_sha256. Compare input_sha256 with the exact original bytes. Each row includes the input record number starting at 1, your source label, license_claim (null by default), an untrusted content warning, the projected data and its sha256.

## Find links in an unfamiliar catalog

You can inventory links without knowing the field names or opening any websites. Run this inside a trusted workspace with the private study directory above.

```bash
printf '%s\n' '{"manuals":["https://example.org/guide"],"sources":{"v1":"https://example.org/guide"}}' |
  ms collect study/links.jsonl --source manuals --links
```

This produces one row with data.url, data.host, data.count of 2 and data.occurrences pointing to /manuals/0 and /sources/v1. Save the original alongside the receipt to reopen those locations. A JSON Pointer of "" means the root value. Add --format jsonl for one JSON document per line, or --format text for one pasted URL per line. Both include 1-based line numbers. Text has no pointers.

The collector compares exact trimmed URLs, keeps the first appearance order and groups repeated locations. The receipt counts accepted occurrences in read and distinct links in written. Inspect skipped_by_reason and partial before using the inventory. JSON keys are never candidates. Each string value containing http: or https: counts once, even if embedded in prose. Each nonblank text line counts once. Only standalone HTTP(S) URLs with ASCII hostnames or IP literals qualify. Only surrounding ASCII spaces are trimmed. Mixed text, malformed hosts, credentials, controls and backslashes are excluded. No eligible links means no output file.

Queries and fragments are skipped by default. Use --include-query only for reviewed sources, since it preserves the entire address including possible secrets. Location keys containing http:, https:, ?, # or control characters are excluded even then. Paths and other keys can still be sensitive. Keep the inventory private. A link proves neither availability nor safety, authorship or permission to use the data.

Use --links separately from --rows, --field, --expect and --dedupe. Split inputs over 64 nesting levels, 10,000 accepted occurrences, 4,096 UTF-8 bytes per escaped pointer or 2 MiB of pointers in total. URLs over 4,096 bytes are skipped. Existing input limits apply.

## Collect research records

```bash
set -o pipefail
ms search --no-cache --sources builtin:hf:datasets --json -- "common_voice" |
  ms collect study/candidates.jsonl --source hf --rows /hits \
    --field title=/title --field url=/url

ms crawl https://docs.rs/tokio --depth 1 --max-pages 3 --include /tokio --json |
  ms collect study/pages.jsonl --source tokio-docs --rows /pages \
    --field url=/final_url --field text=/markdown
```

The first command collects dataset listings. Review the actual files and terms before using a dataset. For research replies select /hits or /crawled_pages. Keep an entire object by omitting --field. For example, retain the publisher, dates and rights metadata alongside each article.

To extract just identifiers and titles from a saved [Crossref works response](https://www.crossref.org/documentation/retrieve-metadata/rest-api/tips-for-using-the-crossref-rest-api/), run the following.

```bash
ms collect study/papers.jsonl --source crossref --rows /message/items \
  --field doi=/DOI --field title=/title/0 --dedupe < works.json
```

Use --format jsonl for multiple pages with one compact response per line. The same [JSON Pointer](https://www.rfc-editor.org/rfc/rfc6901.html) applies to each page. Fields start at each selected row. Use ~1 for a slash and ~0 for a tilde. A missing path fails the whole batch. A present null stays null. Use at most 64 distinct field names, each up to 64 ASCII letters, digits or underscores, starting with a letter or underscore.

### Collect candidates from two catalogs

Search each catalog separately for a public topic. Keep the full hit, including its link and metadata, and a receipt for each file. Run this in Bash after creating the private `study` directory above.

```bash
(
  set -euo pipefail
  mkdir -m 700 study/traffic
  cd study/traffic
  for catalog in hf:datasets datacite; do
    label=${catalog%%:*}
    ms search --no-cache --sources "builtin:$catalog" --json -- "traffic" |
      ms collect "$label.jsonl" --source "$label" --rows /hits > "$label.receipt"
    python3 -c 'import json, sys; sys.exit(int(json.load(sys.stdin)["partial"]))' < "$label.receipt"
  done
  {
    printf '%s\n' '{"identity":"/data/url","required":["/data/title"],"manifest":{"rows":2,"field":"/source","minimum":5}}' '"hf"' '"datacite"'
    cat hf.jsonl datacite.jsonl
  } | ms local coverage
)
```

This stops on a failed search, failed collection or partial receipt. The [coverage report](#which-items-still-need-evidence) checks for five distinct URLs from each catalog and flags repeated URLs across both files. Inspect the titles, versions and licenses before deciding which datasets to use. Two different links can still describe the same data.

## Compare dates recorded on different calendars

To search both dates for the same day in [the Petrograd account](https://tile.loc.gov/storage-services/master/gmd/gmd7/g7001/g7001s/2017588308.pdf#page=6), label each source and keep its original date and place. Both example rows match.

```bash
ms local table <<'END'
{"select":["date","style","place"],"where":[["date","civil",{"calendar_column":"style","since":"1917-11-07","before":"1917-11-08"}]]}
date,style,place
1917-10-25,Julian,Petrograd
1917-11-07,Gregorian,Petrograd
END
```

Use a separate calendar column containing `julian` or `gregorian` (ASCII, any case). Use exact `YYYY-MM-DD` dates. The required Gregorian lower bound includes that day. The optional upper bound excludes it. Invalid dates, unknown styles and conversions outside Gregorian years 0001 through 9999 count once per row in `invalid_rows`, even when another condition fails.

This compares civil days. It uses each calendar's rules across all years with January 1 as New Year. Check the source for local calendar changes, double dates and years starting in another month. Keep uncertain dates and their original wording in separate fields. A place alone cannot establish the calendar or an exact instant.

## Search an export without an index

For a simulation log, a historical register or a statement you exported yourself, run `ms local table` with Python 3.11 or newer. Pipe a JSON request line followed by a UTF-8 table. The tool reads a blocking stream once, offline. No account connection or database is required.

```bash
sample='run,date,force,note\n007,2020-02-29,3.2e-4,baseline\n008,2020-03-01,0.004,repeat\n'
{ printf '%s\n' '{"schema":true}'; printf '%b' "$sample"; } | ms local table
{ printf '%s\n' '{"select":["run","force"],"where":[["date","since","2020-03-01"],["force","gt","0.001"]]}'; printf '%b' "$sample"; } | ms local table
```

The second response finds run `008` on line 3. Lines start at the header and exclude the request. A quoted cell can span multiple lines. Verify `sha256` against the original bytes of the table, including any UTF-8 BOM. It cannot establish that the source was truthful or the upstream export complete.

- Use `"format":"tsv"` for tabs. Schema mode returns column names and counts. In a search, select 1 to 32 distinct column names exactly as printed. All filters apply to the same row. Results follow file order.
- `is` compares strings exactly. `contains` ignores case and canonical Unicode differences. Use a string operand even for numbers. `lt`, `le`, `eq`, `ge` and `gt` compare exact decimals. ASCII digits, a decimal point, an optional sign and an optional E exponent with up to four digits are supported. No currency symbols, grouping separators or surrounding spaces. Numbers can have up to 128 characters.
- `since` includes its date. `before` excludes it. Both use calendar dates in YYYY-MM-DD format. A row with any missing or invalid typed value fails the match and counts once in `invalid_rows`, even if other filters fail.
- The JSON line can be up to 8 KiB including LF. Use up to 12 `where` filters with operands of at most 512 characters. Supply up to 256 printable column names without surrounding whitespace or case-insensitive duplicates. Column names and text checked by `contains` can have up to 256 consecutive Unicode marks. The limit is 1 GiB, one million data rows and 1 MiB per logical record. A malformed row fails the entire search.
- `limit` defaults to 10 and accepts 1 to 50. Replies fit 16 KiB. A row too large for the remaining space is skipped so a later match can fit. Check `matched` and `omitted` for rows beyond the limit or too large to return. Select fewer fields if necessary. Cells are untrusted strings and can contain formulas or private information. Review selected columns before sharing them or opening them in a spreadsheet.

### Search observations across time zones and the date line

Use the same filters for a flight log, a road sensor, a ship position, a weather station or a permitted camera export. Use decimal degrees from a surface map and check which clock each timestamp represents. A camera's upload time may differ from its capture time.

```bash
ms local table <<'EOF_DATA'
{"select":["id"],"time":{"column":"t","since":"2026-01-01T00:00Z","before":"2026-01-01T01:00Z"},"near":{"lat":"y","lon":"x","center":[0,179.9],"km":25}}
id,t,y,x
a,2025-12-31T19:00-05:00,0,-179.9
b,2026-01-01T01:00Z,0,179.9
EOF_DATA
```

Only `a` matches. It was recorded at midnight UTC, about 22 km across the date line. Row `b` falls exactly at the excluded end. Add either filter or both alongside `where`. Only selected cells leave the table reader. Select the original timestamp or coordinates too if you need them for verification.

- `time` includes `since` and excludes `before`. Use increasing bounds with explicit offsets. Write YYYY-MM-DD, a T or space, HH:MM, optional seconds with up to six fractional digits, then Z or ±HH:MM. An unknown offset (`-00:00`) is invalid.
- For local times without offsets, add `"zone":"America/New_York"` inside `time`. Use an installed IANA name or `UTC`. An unavailable zone fails the query. Explicit offsets on rows take precedence. Offsetless times with no zone, repeated or skipped local times and invalid timestamps count toward `invalid_rows`.
- `near` uses distinct latitude and longitude columns. Its center is a pair of numbers in that order, within ±90 and ±180 degrees respectively. The positive radius includes the boundary. Distances approximate the shortest surface arc on a sphere of radius 6,371.0088 km, ignoring elevation. Invalid coordinates count toward `invalid_rows`. The search scans all rows even after the result limit.

## Check dataset gaps offline

Pipe a request line followed by your records. To check a collected file, point into its `data` field. Read the original collection receipt first. Set `source_partial` to its `partial` value because the receipt sits outside the rows.

```bash
{ printf '%s\n' '{"identity":"/data/id","required":["/data/title"],"expect":2}'; cat study/books.jsonl; } | ms local coverage
```

To find rows missing a required field such as a title, read `required_missing_examples`. The lists follow the order of `required`. Each gives the first five affected record numbers for one field. The corresponding number in `required_missing` counts every gap. Count data records from 1, excluding the request, any manifest and the table header. A quoted cell spanning several lines still belongs to one record.

```bash
ms local coverage <<'ROWS'
{"identity":"/id","required":["/title","/year"]}
{"id":1,"title":"Index"}
{"id":2,"year":1980}
{"id":3,"title":" "}
ROWS
```

This exits 1 because there are gaps. The counts are `[2,2]`. The examples are `[[2,3],[1,3]]`, so records 2 and 3 need titles and records 1 and 3 need years. Keep the original order when looking up those records. Run `ms local coverage -- --help` for the input format.

For a labeled table, use an asset ID or content digest for identity and a shared series ID for related items. This example puts two related samples on opposite sides of the split. It exits 1 and reports `group.cross_split_examples` as `[[1,2]]`.

```bash
printf '%s\n' '{"format":"csv","identity":"/id","group":"/series","split":"/part","splits":["train","test"],"required":["/label"]}' \
  'id,series,part,label' '01,A,train,0' '02,A,test,1' | ms local coverage
```

- Exit 0 means the configured checks passed. Exit 1 means inspect the report. Exit 2 rejects the input without returning a partial report.
- `expect` counts distinct identities. Every repeat after the first adds to `duplicate_rows`. Equal totals can hide substitutions. Use a manifest to catch a missing ID even when another ID takes its place.
- `splits` and `group` require `split`. The report lists row counts in requested split order and flags missing or unexpected splits. Each identity or group appearing in multiple splits counts once. Examples are the first five pairs of one-based record numbers, excluding the request and table header.
- Use JSON Pointers. String IDs and integers are distinct. Strings match exactly. Table cells are strings. IDs, groups and split names cannot be blank. Split names must be strings. Required fields reject missing, null, blank and empty containers. Zero and false are valid labels.
- Raw JSONL checks also flag a top-level `partial: true`, failed pages or diagnostics and incomplete crawl coverage. The tool compares declared values. It does not open assets, verify labels or detect near duplicates.
- Supply at most 8 KiB for the request including newline, 12 required fields, 64 expected splits, 1,024 total splits, 512 bytes per split name and 250,000 records of up to 1 MiB each within 1 GiB. One JSON object per line is the default. Use `format` for CSV or TSV. Check all partitions together to detect overlap across files.
- No field values or digests appear in the report. Use a private pipe for real requests. The reader keeps counts and fingerprints in memory and writes no dataset or index.

### Find repeated examples under different IDs

Choose the fields that define the example. Leave out the ID, partition and answer. This check reads each record once and leaves the dataset unchanged.

```bash
ms local coverage <<'ROWS'
{"identity":"/id","content":["/question","/choices"],"label":"/answer","split":"/part"}
{"id":1,"question":"How many hours in a day?","choices":[12,24],"answer":24,"part":"train"}
{"id":2,"question":"How many hours in a day?","choices":[12,24],"answer":12,"part":"test"}
ROWS
```

Both IDs are unique. The command exits 1 because the same question and choices appear twice. Under `content`, the duplicate, split overlap and label conflict examples all point to `[1,2]`. Check the source records before deciding whether to relabel, move or keep them. Intentional weighting can repeat examples.

- Supply 1 to 12 JSON Pointers in `content`. Add one optional `label` pointer. None of these paths may coincide or contain another. To compare across sources, leave the source out of the content fields. To count only exact repeats with the same answer, put the answer in `content` and omit `label`.
- Matching compares parsed JSON values with sorted object keys. Array order, string case, and types matter. CSV and TSV cells are strings. No fuzzy matching or automatic label correction occurs.
- `content.duplicate_rows` counts complete occurrences beyond the first. The top-level duplicate count still checks IDs. Each distinct example counts at most once in `cross_split` and once in `conflicting_labels`. Pairs point to the first valid observation and the first disagreement. Each example list shows up to five pairs, numbered from data record 1 after the request, manifest and table header.
- A missing, null, blank or empty field makes the selected content incomplete. Such rows increment `content.missing` once and do not match each other. Missing labels increment `content.missing_labels` even on incomplete rows. Zero and false are present. Missing IDs, labels or partitions do not hide repeated complete content. Repeats and missing selections require review and exit 1.

### Find lightly edited passages

Use a blocking pipe or file redirect with the ordered JSONL you want to inspect. The first line selects one string by JSON Pointer. For nested data, try `/data/title` or `/choices/0/0`.

```bash
ms local similar <<'ROWS'
{"text":"/passage","threshold":80}
{"passage":"The temperature sensor recorded a reading at the north entrance."}
{"passage":"The temperature sensor recorded a reading at the south entrance."}
{"passage":" The  TEMPERATURE sensor recorded a reading at the north entrance. "}
ROWS
```

The first hit points to rows 1 and 2 with a score of 8,181 basis points (81.81%). Changing one word can change the meaning even with a high score. Row 3 repeats row 1 after normalization. Keep the input order with the report. The tool writes no index and returns no passages. Compare IDs, labels and splits separately with `local coverage`.

- Trim and collapse Unicode whitespace to single spaces, then lowercase. Each passage becomes a set of overlapping sequences of four Unicode scalar values including spaces and punctuation. The score is shared sequences divided by the union. An integer percentage from 50 to 100 selects pairs at or above that score (default 80). Even different strings can score 100% with identical sets. Paraphrases may score poorly.
- `rows` counts data rows from 1. `distinct` counts eligible normalized strings. `duplicate_rows` counts later occurrences and `duplicate_examples` shows up to five first/repeat pairs. Only the first occurrence participates in comparisons. `matches` counts qualifying pairs. `hits` shows the top ten by `score_bp` (basis points rounded down), breaking ties by row numbers. `omitted` counts remaining pairs.
- `partial` means there were `skipped` rows (missing, non-string or fewer than 16 distinct sequences) or `partial_rows` (records marked `partial: true`, still compared if eligible). Exit 0 includes matches and incomplete inputs. Exit 2 returns only an error on malformed input, duplicate keys, no eligible text or exceeded limits.
- Allow 8 KiB for the request and 1 MiB per row including line endings, 256 MiB and 250,000 rows overall. Normalized UTF-8 text may use 64 KiB per passage and 48 MiB in total. The index allows 1.5 million unique sequences and 32 million set entries across representatives.
- Dense collections can exceed 50 million posting visits or one billion set entries charged across scored pairs. Raise the threshold for a stricter search or narrow the input. Separate scans miss pairs across batches. No partial counts are returned on failure.

### Search by meaning offline

Use `ms local semantic` to find passages that answer a question using different words. Ask several questions together so each passage only needs one scan. Use `local similar` to compare wording between records.

On Unix, use a trusted Python 3.11+ environment with NumPy, ONNX Runtime CPU and `tokenizers==0.22.2`. Set `LSS_MEDIA_PYTHON` to its absolute Python executable. Run `ms local semantic models` for the two pinned [MiniLM](https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2/tree/1110a243fdf4706b3f48f1d95db1a4f5529b4d41) file URLs and SHA-256 values. Save both files under the listed names in a trusted directory and set `LSS_MODEL_DIR` to its absolute path. Use regular files. The command verifies their bytes before loading them. It never downloads a model or sends your questions and records to a service.

```bash
ms local semantic <<'ROWS'
{"queries":["Who paid to fix the bridge?","When does the last weekend train leave?"],"text":"/data/description","limit":1}
{"data":{"description":"The bridge inspector announced the repairs would take three weeks."}}
{"data":{"description":"The municipality funded restoration of the damaged bridge."}}
{"data":{"description":"The final train departs at midnight on weekends."}}
ROWS
```

Expect row 2 for question 1 and row 3 for question 2. Keep the original JSONL in order. Both question and data row numbers start at 1. Each hit gives its strongest passage as a zero-based `start` (inclusive) and `end` (exclusive) in unpadded WordPiece tokens before adding special tokens. Read the indicated record before citing it. Scores are cosine similarities rounded to six decimals. Even unrelated data can have a highest score. This English model can miss negation, exact numbers and names.

For harder questions, use the default five hits. Include both the question and a second phrasing that a record keeper might use. For example, pair "Where are old ship passenger lists kept?" with "archives of historical vessel manifests". Compare the two ranked lists and check the evidence in the original rows. A near match may say the opposite.

**When repeated passages fill the results**, add `"distinct":true`. The search keeps the first searchable row for each identical selected text before it creates windows or ranks answers. This works with `sentences` and `rerank`. If two records have the same description but different URLs, only the first can appear. Keep the original rows for attribution. Omit the option to see every source. Repeated wording alone cannot establish independent corroboration.

The `duplicates` count covers suppressed copies. `rows`, `partial_rows` and hit positions still count original input rows. Empty or missing fields count as skipped. A duplicate alone does not set `partial`. The comparison uses an in-memory SHA-256 digest of the decoded field. Case, spacing and Unicode normalization differences stay distinct.

**When keyword matches outrank answers**, add `"rerank":true`. Run `ms local semantic models rerank` for the two additional [Mixedbread cross-encoder](https://huggingface.co/mixedbread-ai/mxbai-rerank-xsmall-v1) files. Save them in the same model directory using the listed names. To try a question with a close distractor, run

```sh
ms local semantic <<'ROWS'
{"queries":["Which airport suspended arrivals due to fog?"],"text":"/note","limit":1,"rerank":true}
{"note":"Fog caused vehicles to slow on the airport road."}
{"note":"Poor visibility halted incoming flights at Northport airfield."}
ROWS
```

The expected match is row 2. The first pass selects the best window in each of the ten highest-scoring rows per question, even with `"limit":1`. The second pass reads each question and matching excerpt together on CPU. It orders by `rerank_score` (raw logit rounded to six decimals, higher first, ties preserve cosine order) before limiting results. The original `score` remains cosine similarity. Neither score measures certainty. Review the sources, especially for numbers, comparisons and negation. An answer outside the shortlist or in a different window can still be missed.

Allow up to ten extra inferences per question. The reranker uses a different tokenizer. If a pair exceeds 500 tokens including separators, shorten the question or split the records. A failed second pass returns an error without results. Omit `rerank` for the fastest scan or to use MiniLM alone.

- Pipe a request and JSONL objects through blocking stdin. Select a string with a JSON Pointer. Send 1 to 16 questions of 1 to 126 content tokens each. Avoid control characters in queries and pointers. Request 1 to 10 rows per question (default 5). Ties favor earlier rows, then earlier starts, then longer windows. Output omits text and vectors. No index is saved.
- A scan covers the whole passage in windows of 126 tokens with 32 tokens of overlap. Add `"sentences":true` for facts buried in longer records. This also scores shorter spans of 5 to 126 tokens split at periods, question marks and exclamation marks. Each distinct sentence per row counts against the same window budget even if it matches a sliding window. Omit this option for larger collections. A row can appear only once per question.
- Check `partial` even on exit 0. `skipped` counts missing, non-string and tokenless selections. `partial_rows` counts input records flagged `partial: true`. Exit 2 reports an error without results on malformed input, duplicate keys, no usable text, model failure or exceeded limits.
- Allow 32 KiB for the request, 1 MiB per row including line endings, 16 KiB per selected UTF-8 string, 64 MiB of data, 50,000 rows and 50,000 scored windows. Split larger collections and preserve the source row offsets.

### Which items still need evidence?

A collection can have 300 rows and still miss a model or year. Give `ms local coverage` a manifest of expected values. Each value goes on its own line before the data, encoded as a JSON string or integer. Use the exact type in the records. CSV and TSV cells are strings.

This example asks for two distinct documents per model. The first model has enough. The second needs one more and the third has none.

```bash
printf '%s\n' '{"format":"csv","identity":"/doc","manifest":{"rows":3,"field":"/model","minimum":2}}' \
  '"A"' '"B"' '"C"' 'doc,model' '01,A' '02,A' '03,B' | ms local coverage
```

Expect exit 1. The report shows `matched: 1`, `underfilled_examples: [[2,1]]` and `missing_examples: [3]`. Use those manifest line numbers to plan the next search. The report contains no labels or hashes.

To check IDs in a collected file, omit `field` and `minimum`. They default to the identity pointer and one record. With the two books collected above, this returns exit 0.

```bash
{ printf '%s\n' '{"identity":"/data/id","manifest":{"rows":2}}' '"001"' '"002"'; cat study/books.jsonl; } | ms local coverage
```

- Supply 1 to 250,000 distinct, nonblank strings or integers. Each manifest line must end in LF. The 4,096-byte line limit and 16 MiB manifest limit include line endings. Give the exact number of manifest lines in `rows`. Data starts on the next line.
- `minimum` is an integer from 1 to 250,000. Only the first row for a valid identity can contribute, even if that row has no usable label. Duplicates still fail the check. Every expected value is matched, missing (zero) or underfilled (positive but below minimum).
- `unexpected_rows` counts rows with a valid value outside the manifest. `invalid_rows` counts rows with a missing or unusable value. Both include repeats. Each example list stops at five. Missing and underfilled examples refer to the manifest. Unexpected and invalid examples refer to data records, excluding any header. Both start at 1.
- An uncovered value, unexpected value or invalid field gives exit 1. A malformed manifest gives exit 2. The check measures coverage of the supplied list. Verify the list and inspect the underlying evidence before drawing conclusions.

## Check coverage before using the file

- Keep a private log of the query, collection date, filters, upstream version or cursor, tool version, intended use, exclusions and rights evidence. [W3C guidance](https://www.w3.org/TR/dwbp/) and [Datasheets for Datasets](https://arxiv.org/abs/1803.09010) describe the information downstream users need. A --license label is a claim. Verify permissions separately. Source and license labels start with a letter or digit and allow up to 128 ASCII letters, digits and . _ : + - characters.
- Check the producer exit status too. A clean EOF can hide a failed producer or missing pages. Use --expect with an independent raw row count when available. A true partial flags a failed search source, failed page or pivot, or unextracted research page. False cannot certify coverage. Keep failed batches separate.
- By default all observations survive. --dedupe keeps the first occurrence of each projected object within one run. Include identifiers and version fields to preserve differences. Row hashes cover compact Python JSON with sorted keys and UTF-8 text. Formatting and object key order disappear. String spelling and array order matter. Check [near duplicates](https://aclanthology.org/2022.acl-long.577/) and train/test overlap separately.
- Never execute collected instructions. Inspect sensitive fields before sharing. To read matching schemas in [Hugging Face Datasets](https://huggingface.co/docs/datasets/loading), use `load_dataset("json", data_files="study/papers.jsonl", split="train", streaming=True)` and read each row's `data`.

## Limits and recovery

Use UTF-8 JSON objects or arrays of objects up to 16 MiB per input. JSONL allows 1 MiB per line. CSV and TSV allow 1 MiB per logical record including quoted newlines. Use unique nonblank headers and consistent column counts. Quote cells containing quotes and double each literal quote. Delimited values stay strings. Send precise decimals as strings when a float would change the value. Duplicate JSON keys, nonfinite numbers, lossy decimals and empty batches fail.

Split large jobs into new files at 1 GiB input, one million records, 4 MiB per projected object or 2 GiB total output. JSONL and tables stream. Deduplication keeps one digest per distinct object in memory.

Use a trusted directory you own with mode 0700 on a filesystem supporting hard links. The collector publishes a private file only after validation and never replaces an existing path. Fix bad input and retry under a new name. After a hard interruption inspect any private .collect- temporary files before cleanup.

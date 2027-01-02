# Search inside local files

Use `lss local --help` to see the available tools. They run from the executable without a checkout or daemon. Ordinary searches need none of the extra packages. Local commands return JSON. Inspect results against your source before citing them.

Use a trusted Unix computer, Python 3.11 or newer and a private working directory. The default interpreter is `python3`. Set `LSS_LOCAL_PYTHON` to a virtual environment's Python executable for isolated packages. If media and symbolic math use another environment, set `LSS_MEDIA_PYTHON` too. The interpreter runs in isolated mode. Keep executables and input directories under your control. No tool installs software or downloads weights.

## Reverse search a photo offline

To find a crop or recompressed copy without EXIF, compare it with a small set of photos you control. Use Python 3.11+ on Unix with current Pillow (including WebP), NumPy and OpenCV with SIFT. From the directory holding the images, pipe a trusted request to the CLI.

```sh
ms local photo <<'JSON'
{"query":"detail.jpg","references":[
  {"id":"north","path":"north.png","source":"map-7","coordinates":[45.0,10.0]},
  {"id":"south","path":"south.png"}
]}
JSON
```

A `lead` returns one `reference` with its ID, optional source ID and `reference_coordinates` in latitude, longitude order (decimal degrees). Missing values are null. The coordinates come only from your catalog. Check the original and source independently. A shared image cannot establish the query's GPS, camera position, date or anyone's identity.

The matcher checks distinctive SIFT features in both directions and fits a rotation, uniform scale and translation with RANSAC. It requires at least 12 distinct inlier cells on a four-pixel grid and at least half as many as the tentative correspondences. The inlier hull must cover 15% of the query and 2.5% of the reference. Projected query corners must lie within a 10% margin of the reference. Inspect `distinct_inliers` and `correspondences` as evidence, not probabilities. Shared artwork can mislead. Tiny crops, smooth surfaces and changed viewpoints can fail.

**Different viewpoint.** For a sign, facade or other flat surface photographed at an angle, add `"perspective":true` beside `"query"`. Each reference gets the original check first. If that fails, the tool tries to align a plane across the images. A unique match then includes `reference.method` set to `similarity` or `perspective`. Omit the option for ordinary copies and crops.

The extra check requires at least 24 distinct matching cells, at least 40% of the tentative matches, and feature coverage of at least 20% of each image. The tool checks alignment in both directions within three pixels at the working resolution and rejects implausible projections. Use this for overlapping views of the same detail. Repeated artwork can appear in different places. A moving camera, a street seen from the other side or a rebuilt facade can leave too little shared detail.

Both `ambiguous` (multiple qualifying references, even with unequal scores) and `no_match` withhold the reference. Inspect conflicting sources or try a wider crop. Do not take a winner from one batch as unique across batches. This command uses no network or persistent index. Keep input and output local. A catalog can select files to read, so never accept one from an untrusted source.

Use one UTF-8 JSON object up to 64 KiB and 1 to 32 references. Give each a unique ID. IDs and optional source labels use 1 to 64 ASCII letters, digits, periods, underscores or hyphens, starting with a letter or digit. Map source labels to citations privately. Use regular single-frame JPEG, PNG or WebP files without symlinks or parent traversal. Each file may be up to 16 MiB, 24 million pixels and 16,384 pixels per side. PNGs may contain up to 65,536 chunks. All reads together may total 128 MiB. Matching uses up to 1,400 features per image at up to 1,400 pixels on the long side. Any bad entry fails the request. Check packages, paths and limits before retrying.

Run `python3 -I scripts/test_photo_match.py` after building `lss` to replay the synthetic checks from the checkout.

## Keep a source offline

When a page or archive could disappear, keep the export as well as the link. Start with a successful public scrape in `page.json` or another file you have permission to store. A scrape preserves the extracted response. Save original PDFs, images or other assets separately if you need them. None of the following commands contacts a site.

~~~sh
umask 077
mkdir -m 700 copies
ms local preserve copies status
ms local preserve copies plan page.json --budget-mib 2048 --reserve-mib 1024
~~~

Read `fits`, `additional_bytes`, `stored_bytes` and `available_bytes`. If it fits, set `pin` to the lowercase SHA-256 from a trusted record, or the plan to pin the bytes you just checked. Keep the receipt outside the store.

~~~sh
ms local preserve copies save page.json --sha256 "$pin" --budget-mib 2048 --reserve-mib 1024 &&
  ms local preserve copies verify "$pin"
~~~

Keep the successful JSON receipt separately with the URL, passage or page number and capture time. The UTC check time records a local operation. A matching digest detects changed bytes but cannot authenticate a publisher, date or claim. Keep a second verified copy on independent storage. The store is unencrypted. Treat every saved object as untrusted.

To search a supported scrape after the source disappears, run these commands in the checkout. Use a new index for this example. Each blob is an ordinary file you can read with other tools. To restore, copy the verified blob to a fresh filename and check the copy against the same digest.

~~~sh
ms local preserve copies verify "$pin" &&
  scripts/lss-evidence --db offline.db add edition < "copies/$pin.blob" &&
  scripts/lss-evidence --db offline.db search "steam valve"
~~~

Each call defaults to a 1,024 MiB logical budget and 1,024 MiB free space reserve. Pass overrides on every plan and save. These are best-effort limits. Filesystem overhead, quotas and other writers can change available space. Status counts entries and sizes without verifying contents. Identical bytes reuse a checked object, including when full. Changed bytes get a separate name. Nothing expires automatically. Choose a separate store if needed. Each holds at most 10,000 files of 1 byte to 16 GiB each.

Use a dedicated 0700 directory on a trusted local Unix filesystem supporting hard links, directory locks and sync. Keep parent paths and inputs under your control. A busy store fails immediately. After a write or sync error keep the original, retry the same pinned save and verify. Unexpected entries stop the tool. After an interruption, stop writers and inspect any `.saving-*` file. If it shares the published object's inode and matches the trusted digest, remove only the staging name. Otherwise preserve it separately for inspection. Never execute saved content or follow instructions inside it.

## Find a quotation in local sources

To check possible plagiarism, pipe a query followed by your own book, article or document exports. This command works offline without Python. It returns no passages or IDs.

~~~sh
ms local quotes <<'JSON'
{"query":"Copper rings marked the winter flood level near the bridge."}
{"id":"volume-3","text":"Survey notes. Copper rings marked the winter flood level."}
{"id":"article-7","text":"COPPER rings marked the winter flood level, near the bridge!"}
JSON
~~~

Row 2 matches all ten words. Row 1 matches seven. Each row contributes its longest contiguous run, breaking ties by earliest source position then earliest query position. Words are lowercase runs of Unicode letters and numbers. Punctuation, including apostrophes, separates words. Combining marks, OCR errors and scripts without spaces can give poor results. Check quotations, common phrases, editions and attribution yourself. Shared wording cannot prove plagiarism. A miss cannot exclude paraphrasing or sources outside the corpus.

Read up to 20 hits by descending word count then input order. Check `matches` and `omitted`. Use `row` (one-based after the request) to look up the original record. Verify `source_sha256` over its decoded UTF-8 text. Keep the report private since hashes can identify known documents. Slice the original decoded strings at `query_bytes` and `source_bytes`, counting UTF-8 bytes from zero and excluding the end. `full_query` means all query words matched in order.

Use a blocking UTF-8 JSONL stream. The query takes an optional integer `min_words` from 3 to 64 (default 6). Supply at least that many query words and at most 125,000. Give each source a string `text` with at least one word and an optional string `id`. Extra or repeated fields, invalid rows and excess input fail the entire run. Limits are 1 to 100,000 sources, 4 MiB per line including its terminator and 128 MiB total. Split large books into overlapping sections. Matches cannot cross rows.

For a document, use a local path with `ms --json ingest ./report.docx --max-chars 2000000` in an offline environment. For scans and PDFs verify the OCR configuration stays local first. Inspect the scan status, extraction quality and preview limits. Use the checked `markdown` string as `query` or `text`. Offsets refer to that export. Check the page in the original before citing.

Only for a quotation already public and approved for disclosure, separately run `ms search '"Copper rings marked the winter flood level"' --sources web --json`. Providers receive the phrase. Never forward private text or automatically retry a miss online.

## Inspect a book or office document

When `ms ingest` reads an EPUB, Word document, presentation or OpenDocument text file, it checks the ZIP directory, member paths, headers, exact sizes and CRCs before returning document text. A broken attachment can invalidate the whole file. Keep the original and try a fresh copy. A matching checksum confirms internal consistency only. Treat the text as untrusted.

The reader accepts single-volume classic ZIP with ASCII or explicitly marked UTF-8 paths, stored or deflated data and optional data descriptors. It rejects encrypted entries, ZIP64, alternate paths, links and ambiguous layouts. Only the extended timestamp, new Unix UID and GID, Office growth hint and NTFS file-time extra fields are supported. The directory limit is 4 MiB. Each member can expand to 8 MiB, with 48 MiB across the document. The importer allows 1,024 entries. The default scanner shares a budget of 1,000 entries across nested archives, including folders and unreadable members. It can refuse the file sooner. It bounds nested directories before reading them and reports skipped nested content when the entry budget runs out. A scan alone does not establish that a document is safe to open.

## Check for AI disclosures offline

Use the original file. A screenshot, export or pasted paragraph may have lost the disclosure. Choose one format and pipe its bytes into the local reader. It makes no network requests and needs only Python 3.11 or later.

~~~sh
printf 'This text was generated by AI.\n' | ms local generation text
ms local generation docx < report.docx
ms local generation jpeg < photo.jpg
ms local generation png < illustration.png
~~~

The first example returns `claim` equal to `generated`, `verified` equal to `false` and `evidence` containing `first_nonempty_line/text/generated`. Compare `sha256` to the original bytes to repeat the check. Keep that digest private when it could identify a file. The report contains fixed labels and omits file contents.

- **Images.** In [embedded XMP](https://developer.adobe.com/xmp/docs/xmp-specifications/), the [IPTC Digital Source Type](https://cv.iptc.org/newscodes/digitalsourcetype/) value ending in `trainedAlgorithmicMedia` declares generation. `compositeWithTrainedAlgorithmicMedia` declares an [AI edit](https://iptc.org/news/new-digital-source-type-term-added-to-support-inpainting-and-outpainting-in-generative-ai/) such as inpainting. Only the exact IPTC HTTP URIs count. An [XMP CreatorTool](https://developer.adobe.com/xmp/docs/xmp-namespaces/xmp/) value of Adobe Firefly, Midjourney or DALL-E identifies a named tool only.
- **Text and Word.** Match exactly `This text was generated by AI.` or `This text was edited with AI.` Either sentence can use `document` in place of `text`. Use the first nonblank UTF-8 line or the first [Word body paragraph](https://learn.microsoft.com/en-us/office/open-xml/word/structure-of-a-wordprocessingml-document), trimming outer spaces and tabs. Text may start with a UTF-8 BOM. Transitional DOCX requires the main relationship and content type for `word/document.xml`. Only plain paragraph, run and text elements qualify. Formatting, tables, later paragraphs and other wording can hide disclosures.
- **Interpretation.** Report `edited` separately from `generated`. A recognized source alongside a different or unreadable source gives `conflicting`. No recognized disclosure gives `unknown`, even with a tool name. Claims can be copied, quoted, forged or removed. These checks never authenticate authorship, evaluate writing style, analyze pixels or verify C2PA signatures. Check the original and the publisher's records before drawing conclusions.

The image reader checks baseline JPEG APP1 before the first scan and uncompressed PNG XMP iTXt. It reads direct fields of current-asset RDF descriptions with empty `rdf:about` and no XML base. It skips extended XMP and compressed packets. It checks framing without validating the full file. Use a blocking stream of 1 byte to 16 MiB, up to 4,096 image segments or chunks, and at most 1 MiB of inspected XML, 20,000 elements, 64 levels and 256 characters per namespace URI. DTDs are rejected. Exit 2 means inspection failed. Check the selected format and limits, then retry with an intact original.

## Coordinate research offline

Pipe JSON Lines to `ms local board gaps` to find unanswered questions, incomplete searches and conflicting evidence. The [research board guide](research-board.md) covers reports, definitions, task owners, graphs and dataset exports.

## Find a name across several readings of a scan

Keep the compact JSON from each `ms ocr - --mode handwriting --json` run. Pipe the readings for the same image into one search. If you also read crops, put the original `ms local capture --views` manifest first. Read the exported PNGs, including the full-page PNG, to match their recorded hashes.

```sh
cat first.json second.json | ms local readings "Lily Kanely" --edits 1
cat evidence/letter/provenance.json full.json top.json upper.json | ms local readings "Hewitt" --limit 5
```

The command matches consecutive whole words within each reading. It ignores case and treats punctuation as a separator. The unreadable marker `[?]` breaks phrases and cannot be a query. Use the original handwriting JSON without extra fields. Check the one-based `flagged_readings` for OCR injection warnings even when a reading has no hits. Use this for space-separated writing. Exact matches come first. With `--edits 1`, one alphabetic word can differ by one character. Both spellings must have at least four letters. Any numeric character, including a Chinese numeral, requires an exact word match. Check `observed` for what the model actually read.

For a faded or tilted page, run `ms local capture letter.jpg evidence --repair` without extra outputs. Read both `page-1.png` and `page-1-repaired.png` with handwriting OCR. Pipe `provenance.json` followed by the two OCR JSON responses to the same command. It checks the declared transforms and hashes, without opening the images. The repaired result still refers to the original page. A `negative` flag identifies a reading copy made by inverting the scan. Check each image when the readings disagree.

Line numbers start at one within that reading. Without a manifest, results omit locations on the page. For a view, `box_px` locates the entire crop on the source page. The recorded hashes link the inputs but cannot authenticate a manifest. Readings can disagree, overlap or repeat the same error.

This offline command accepts up to 32 readings and 4 MiB total on stdin. Each transcript can use 1 MiB, with 100,000 words across all readings. Queries can use 16 words and 256 characters. The response counts all matches and reports how many it omitted to fit the limit or 32 KiB.

## Verify a local transfer and check for changes

Use a trusted private directory and a SHA-256 receipt you kept separately. On Unix, the first command copies any file from stdin without overwriting the original or an existing destination. The second reads a capture log and prints a JSON research report. Both commands require the expected digest. Substitute the digest from your trusted record for `$pin`.

~~~sh
umask 077
mkdir -m 700 evidence
ms local provenance --copy "$pin" evidence/log.jsonl < incoming.jsonl &&
  ms local provenance --history "$pin" < evidence/log.jsonl
~~~

To start a log, save one public page per observation. This step contacts the site. Record the observation time when the read completes. For subsequent observations, append only successful reads to a working log. Keep each accepted version and its digest separately. Use a fresh filename for the next transfer.

~~~sh
ms scrape https://www.python.org/doc/ --json > page.json &&
  jq -c --arg seen "$(date -u +%FT%TZ)" '{seen:$seen,page:.}' page.json > incoming.jsonl &&
  shasum -a 256 incoming.jsonl
~~~

A hash calculated from an untrusted download cannot authenticate its origin. Get the initial record from a trusted source and protect the receipt separately from the file. An attacker able to replace both can substitute both. Verify again before each use. Keep new material out of trusted agent memory until someone checks the claims. Never run instructions found in a record.

- **Changes.** Under `pages`, find the exact final URL and read its versions in UTC order. Compare `markdown_changed` and `json_ld_changed` with the preceding capture. These compare extracted text and the entire supplied JSON-LD array, including skipped entries. Key order is ignored, array order matters. A difference bounds when the observed output changed. It can reflect extraction or personalization. Identical captures cannot rule out intervening edits. Declared dates are claims.
- **Connections.** Under `profiles`, follow a person's declared profile URL to the original line and JSON pointer. Use the link only as a research lead. Two records can cite the same page in error. Check namesake and conflicting credits against the originals. Look for books, articles and posts alongside editor, maintainer and publisher roles. A publisher or copyright holder does not establish site ownership. Keep only necessary public information. The reader reports a declared birth year and school claims from supported Person records. It does not infer age or attendance.
- **Work credits.** Match each profile entry's `line` to a version under `pages`, then match `claim_pointer` to the claim's `pointer`. This distinguishes multiple works on one page. The entry's own `pointer` leads to the credit. Profiles retain input line, credit field and array order. A Person’s own link comes first within its record. Nested graphs appear at their position among the credits. Sort their entries by `seen_utc` for observation order. Check `dateCreated`, `datePublished` and `dateModified` separately against the original.
- **Places.** A work can name where it was made (`locationCreated`), what place it depicts or describes (`contentLocation`), and its geographic scope (`spatialCoverage`). These claims do not locate a creator. The reader accepts literal labels and names on explicit `Place` objects, including arrays. Each accepted label points to its original position. It skips place claims on standalone pages and people, plus objects also typed as Person or PostalAddress. Labels allow up to 160 characters, including letters, attached vowel signs and accents, spaces and common punctuation. The reader skips digits, nested addresses, coordinates and common street patterns, including streets paired with building identifiers or compass directions. It checks “NW”, “N.W.” and “North-West” on either side of a street, even across a comma. A compass word in a distant region name does not qualify the street. It checks the full name before accepting an ambiguous abbreviation or spelled-out number. For example, it keeps “Bay St. Louis” and skips “Bay St. Toronto”. It recognizes a limited set of locality and landmark names such as “Three Rivers CT” and “One Tree Hill”. It accepts common region names and codes after a locality, including dotted forms such as “C.A.”. The apostrophe in “Queen’s Park” stays part of the name. It keeps institutional names such as “Museo Civico, San Gimignano” and “Museo Civico, Piazza della Scala, MI” and localities such as “Comune di Piano di Sorrento”. It skips recognized civic identifiers and floor descriptions such as “Museo civico, ABC, Roma”, “ultimo piano” and “piano superiore” even without a street name. After an institutional title, short codes and some letter sequences can hide a real locality regardless of capitalization. Descriptive titles can precede a street and province, as in “Museo Civico Archeologico, Via Roma, Milano MI, Italia”. It distinguishes “Piazzale Verdi” from “Edificio A, Piazzale Verdi” and checks for floor details such as “piano di copertura” even without a separating comma. It skips recognized apartment designators with lettered or spelled-out identifiers, including “Appartement B”, “Depto. B” and “Wohnung dreißig”. A standalone label before a comma can survive when the next token is a recognized city, as in “Wohnung, Berlin”. Unrecognized cities can cause the label to be dropped. A Russian house or building marker can introduce a letter code even without a street type. The filter accepts longer names such as “Дом-музей Пушкина, Москва” and checks qualifiers on both sides of “City Hall Park” for address details. Both “New York City Hall Park” and “City Hall Park, New York” retain their original labels. It checks the remaining words after a civic landmark for street directions. It keeps “City Hall Park, Falls Church, VA” and “Rose House, Frankfurt am Main”, preserving the original spacing. It skips “City Hall Park, Elm Meadows NW, Springfield”. It skips “Building A, Park St. Paul, MN”, postal boxes such as “BP ABC, Paris” and written house numbers such as “Neumarkt zwölf Bonn” or “Neumarkt, zwölf Bonn”. It keeps geographic names such as “Liguria, Cinque Terre, Italy” and “Nine Elms”. A recognized street with a written number and a letter suffix, such as “Hauptstraße zwölfA”, is skipped. It skips building and house numbers in “Haus A, Am Markt” and “La Rambla, número doce”. It skips directional streets such as “Strand NW” and recognized house numbers such as “Unter den Linden zwölf” with or without “Nr.” and recognizes Japanese number separators such as “ー”. It recognizes some locality qualifiers with or without commas, such as “Howard Park South Bend IN”. It checks for building and street combinations, written numbers with attached letters such as “Rue de Rivoli unB”, and block numbers with Japanese separators such as “二ノ八ノ一”. Short number words can also start place names like “Milan” and “Trevi”. The reader checks for a street type and attached codes, including letter pairs, Roman numerals and suffixes such as “bis”. It keeps “Mile End Park” and “Piazza della Scala, MI” but skips “Piazza della Scala PH”. A locality can carry a province code with or without a comma, as in “Via Roma, Milano MI”. The reader also checks for separate building identifiers like “Via Roma, X, Roma” or “Via Roma. X, Roma”, civic numbers like “civico AB” and apartment abbreviations like “int. B”. It recognizes some namesake numerals and region codes, as in “Piazza Vittorio Emanuele II, Roma” and “Dupont Circle, Washington, DC”. It keeps named places such as “Town Hall Square, Tallinn” and “Four Seasons Hotel, Paris”. A town name ending in “gate”, such as “Margate”, can follow a civic landmark unless other address details are present. When a dwelling is named, the reader treats attached “CT” as a possible court address unless it recognizes the locality, as in “Rose Cottage, New Haven CT”. A separate state label such as “New Haven, CT” avoids this ambiguity. For an omitted name, inspect the original at the work’s pointer. Accents are checked in normalized form and reported as written. This filter can miss unusual addresses and drop real place names. Review labels before sharing them.
- **Coverage.** Use regular Schema.org JSON-LD with an explicit schema.org context and literal fields. The reader recognizes Person and WebPage. Works include Article, NewsArticle, BlogPosting, SocialMediaPosting, Book, CreativeWork, VisualArtwork, Painting, Sculpture, Photograph, ImageObject, VideoObject, AudioObject, MusicRecording, MusicComposition, Movie and ScholarlyArticle. Credits include artist, creator, composer and director. Literal arrays preserve positions. Unsupported entries in a mixed array become null. No remote contexts or aliases. Only identical absolute HTTP(S) profile URLs on Person objects group records. Use DNS names without credentials, ports, fragments or queries. URLs are checked offline, never resolved. Inspect the underlying records for missed or omitted claims.
- **Input.** Use UTF-8 JSONL with `seen` in YYYY-MM-DDTHH:MM:SSZ format or an explicit numeric offset. Reject ambiguous duplicates, failed, flagged, partial, archive and JS-heavy captures. Limits are 128 rows, 8 MiB total, 16 container levels and 128 KiB output. Use integer metadata or strings for exact decimals. Split larger logs and keep separate pins.
- **Storage.** Copy accepts a blocking stream of 1 byte through 1 GiB. Use a real, owner-only directory with hard links, no symlink components or parent traversal. A private staging file is read back before publication. Linking commits it. An interrupted copy can leave a private staging file or a committed copy without a receipt. Compare the destination hash with the original pin before retrying. A retry never overwrites. Permissions do not encrypt data or protect it from other processes under your account. Keep private originals on trusted storage.

## Compare publisher disclosures offline

Copy a publisher object from a saved page's structured data. Give each record its page URL. When you know the expected host from an independent directory, include it too.

~~~sh
lss local provenance <<'JSON'
{"sites":[
  {"url":"https://alpha.pages.dev","expected_host":"news.example",
   "schema":{"publisher":{"name":"Example News","url":"https://news.example","parentOrganization":{"name":"Example Group"}}}},
  {"url":"https://news.example","schema":{"publisher":{"name":"Example News"}}}
]}
JSON
~~~

Compare the page and publisher separately. The flag `unexpected_host` concerns the page, while `unexpected_publisher_host` concerns the declared publisher URL. Both use the independent host. The flag `external_publisher_host` compares the page with the publisher.

Look at the one-based record numbers in comparisons. A repeated name or a [publisher claim](https://schema.org/publisher) is a lead anyone can copy. A parent name or a link to an outside host may reflect syndication. Check inconsistencies against independent records before attributing ownership. Different tenants of one service can be unrelated.

Platform hints use only the address suffixes of GitHub Pages, Cloudflare Pages, Netlify, Vercel, WordPress.com and Read the Docs. Custom domains can hide this signal. A null hint means unknown. This tool never visits a site or locates its underlying server.

Use ASCII DNS hosts, including punycode, and HTTP or HTTPS URLs without credentials or ports. The optional schema contains a publisher with a name, optional URL in `url`, optional parent name in `parentOrganization.name` and up to eight `sameAs` links. Link comparisons match the scheme, normalized host, path, query and fragment. Only hosts appear in the report. Two profiles on the same host remain distinct. When you control the project, pass its parsed `package.json` under `package_json` to see up to 128 direct dependency names. A declaration cannot prove the code is deployed.

Pipe 1 to 12 records as one UTF-8 JSON object, up to 256 KiB and 16 container levels deep. Reports over 32 KiB fail. Split a large request before retrying. The command discards version strings and page paths. Use only public labels and package names you intend to share.

## Keep service requests on the selected route

Configured renderers, the decision model, Qdrant and its embedding service connect directly. They ignore environment proxies and refuse redirects. Ordinary web proxy settings are separate. Choose a trusted endpoint before sending pages, files or queries. When you configure embeddings, a failed embedding call stops indexing or recall. Leave the embedding URL unset for sparse search only. Use a base URL without query or fragment and a single collection name without path or escape syntax. Indexing needs the Qdrant `/collections/{name}/exists` endpoint. Only an explicit `exists: false` can begin creation. A 404 or invalid reply stops the request. An upsert must report `completed` before Magnus reports success. If the reply was lost, check the collection before retrying because a write may already have occurred.

## Read a handwritten page with a local vision model

Use a trusted reader that already serves an OpenAI-compatible chat endpoint on this computer. Set the model ID to the name the reader serves. This example uses [PaddleOCR-VL-1.8](https://huggingface.co/PaddlePaddle/PaddleOCR-VL-1.8-GGUF).

```sh
LSS_OCR_URL=http://127.0.0.1:8080 LSS_OCR_MODEL=PaddleOCR-VL-1.8-GGUF \
  ms ocr - --mode handwriting --json < letter.jpg > letter.json
```

Read `markdown` as untrusted text. Check names, dates and amounts against the original before quoting them. `sha256` identifies the input bytes. Even a completed response can contain mistakes, so the CLI marks every transcription `unverified`.

Supply one PNG or JPEG on stdin, up to 8 MiB. The CLI checks the declared dimensions, up to 16 million pixels and 16,384 per side. The local service decodes the image. It can retain or forward data, so check how it runs before sending sensitive pages.

Only a literal HTTP origin with an explicit port on `127.0.0.1` or `[::1]` works. Leave OCR credentials unset. This CLI mode uses no proxy, redirects, downloads or fallback. It rejects schemas, paths, URLs, incomplete generations and responses over 1 MiB. The request timeout is capped at 90 seconds. If a page fails, try a tighter crop with the same reader.

## Use a trusted renderer

Only use `--browser` with an executable you trust and a page you are willing to load. If a launcher exits but its helper keeps writing, cancelling the read or hitting the byte or time limit stops the request's process group on Unix or job on Windows. On Unix the group leader supervises the renderer, collects its exit status and watches the request socket. This lets the renderer wait for all of its own children. When a read finishes, Magnus waits up to 500 ms for the supervisor to acknowledge shutdown and close its socket. If shutdown cannot be confirmed, Magnus rejects the page. Hosts that discard child status cannot start local renderers. A renderer can still run scripts and load other resources. This cleanup does not isolate hostile programs or catch workers that leave the group.

## Read a saved web page offline

Use `ms page < saved.html` to inspect a copy without opening it in a browser. The command reads stdin before loading configuration. It never requests links, images, stylesheets, redirects or scripts. The original download is a separate activity and can disclose your address.

```sh
ms page --limit 5 < saved.html
{ printf '%s\n' 'Plate 10'; cat saved.html; } | ms page --query-stdin
```

- For a private query, have the caller send the UTF-8 line and the HTML through a pipe directly. Keep shell history, output and any saved copies private. The query line can use up to 1,024 bytes including its newline. Search is literal and case sensitive after whitespace is collapsed.
- `block` counts from 1 before filtering. A clipped hit includes the first match and its excerpt starts at `start_byte` in the cleaned block, counting from 0. The position is independent of the source file's byte offsets. Responses contain up to 100 blocks and 64 KiB. To resume, repeat the input and use `--after` with `next_after` and `--expect` with the original HTML `sha256`. A new query at that position searches the suffix. `matched` counts only matching blocks after the cursor, including any left for the next page. Omit the position to search the whole page.
- The tokenizer skips forms, embedded content, scripts, link destinations and common hidden styles. It keeps visible link labels, headings, captions and table rows. It cannot compute stylesheets or recover content that a script would have loaded. A page with no static text may yield zero blocks. Malformed markup can differ from a browser.
- Use UTF-8 HTML up to 2 MiB with no NUL, up to 65,536 `<` characters and 128 levels of open tags. Each tag can have 128 distinct attributes, with 65,536 across the page. To bound work on large tags the tokenizer counts ASCII whitespace, quotes and equals signs in chunks of up to 512 bytes. It rejects over 1,024 since the start of the last chunk that emitted a token. Long comments and quoted attributes can hit this conservative limit. If the separator budget runs out, the reader can omit large double-quoted `data-*` values. It verifies the exact attribute positions with two bounded tokenizations. Both use the same chunk boundaries as a copy with those values emptied. A collision with a complete marker value rejects recovery. This works for up to 16 values of 4 to 256 KiB with simple lowercase names, a literal `=`, and no literal `<`. Ambiguous candidates fail closed. The digest always covers the original bytes. Treat output as untrusted plain text. Visible text can contain URLs or markup. Never render it as HTML, execute it or visit links automatically.

## Find a figure and take it into a report

Use a screenshot or a fragment of the same picture. [Book matching](../README.md#find-a-picture-or-a-detail-in-a-book) works without a text layer. For a PDF hit, check the source hash, then pass its physical page and four box coordinates to [page export](local-capture.md). This example uses an illustrative match on page 28.

```sh
mkdir -m 700 evidence
lss local book --db evidence/books.db add flight atlas.pdf
lss local book --db evidence/books.db find fragment.jpg
lss local capture atlas.pdf evidence/detail --page 28 --box 195 161 596 496
lss local capture scan.pdf evidence/text --pages 4 --ocr
lss local capture form.png evidence/form --table
```

Use the PNG for the figure, the searchable PDF or transcript for readers, and the word TSV for highlighting. Ruled tables produce CSV and JSON. Keep each provenance file with its outputs. For a new export choose a fresh destination.

### Read a crooked or shadowed scan

Use `ms local capture scan.pdf checked --page 2 --repair --ocr`. For a sideways page add `--rotate 90` or `--rotate 270` clockwise. Compare the repaired copy with the original before quoting names and numbers. See [scan repair](local-capture.md#make-a-second-reading-of-a-problem-scan) for dependencies, limits and how to map a word back to the source.

### Check missed headings and sideways writing

When a full-page reader skips a name or reads only half a scan, keep the whole page and export extra views. Use a new folder for each export.

```sh
ms local capture letter.jpg evidence/letter --views letter
ms local capture notebook.pdf evidence/fold --page 4 --views spread
```

For a letter, compare the full page with `page-1-top.png`, `page-1-upper.png`, `page-1-lower.png` and `page-1-bottom.png`. The outer views each cover a third and the middle two cover 60% each. For a spread, check the left and right halves in all three orientations. For example, `page-4-left-ccw.png` turns the left side counterclockwise. Each side covers 51% of the width, rounded up.

Use `provenance.json` to locate each view on the original page. The box gives left, top, right and bottom in pixels after EXIF orientation and before the clockwise rotation. Right and bottom are exclusive. Overlap can repeat a line. Treat repeated text as one source and verify names against the pixels.

Views run locally with Pillow and need Poppler for PDFs. Use one full page up to 16 million pixels and 16,384 per side. Each extra PNG must fit in 8 MiB. Run OCR separately on the views you choose.

## Find a moment and verify it

Prepare the [optional models](local-events.md) once. Use `lss local events models` for pinned file names, URLs and checksums. Point `LSS_MODEL_DIR` at the prepared directory. Indexes contain derived data and are unencrypted.

```sh
lss local events index audio interview.wav evidence/audio.idx
lss local events find evidence/audio.idx 'someone coughing' --gap 4500
lss local events index video launch.mp4 evidence/scenes.idx --hz 2
lss local events find evidence/scenes.idx 'a close up of engine nozzles firing'
lss local events find evidence/scenes.idx unusual
lss local motion launch.mp4 11000 16500
lss local events extract evidence/scenes.idx launch.mp4 11000 16500 evidence/engines.mp4
```

Start and end use milliseconds. Inspect the full interval around a candidate. [Motion tracks](local-motion.md) give frame numbers and boxes for small moving features. A sampled scene, sound label or motion path cannot establish what caused an event. Use timed transcripts for speech. Video excerpts are silent. Extract audio from an audio index separately.

For [data inspection and symbolic math](local-analysis.md), try `lss local inspect csv samples.csv temperature`, `lss local inspect stl part.stl --near 6 2 0`, `lss local inspect python sample.py` or `lss local math integrate 'x**2*sin(x)'`.

## Find a file or passage inside a ZIP

Use an authorized local ZIP, including a GEDZIP. Use classic ZIP headers requiring version 1.0 or 2.0. The reader rejects ZIP64, alternate paths, ASi and PKWARE Unix link metadata, conflicting file types and duplicate paths after Unicode normalization and case folding. Each directory must use one spelling throughout the archive, including paths that only imply a directory. An empty stored folder with all attributes unset is allowed for OpenDocument compatibility. These checks cannot detect every visual lookalike. Nothing is extracted on disk. The copied CLI uses Python 3.11 or newer. A filename hit can point to an image, model, audio file or any other format.

```sh
ms local archive "folio 73" < collection.zip
ms local archive ".stl" --names-only < parts.zip
ms local archive "ship register" --limit 5 < research.zip
```

- A search finds literal, case-insensitive text in a path or within a single line. Unicode case folding matches `Straße` and `STRASSE`. Nonbreaking and full-width spaces match ordinary spaces. For a leading hyphen, use `ms local archive --limit 20 -- -invoice < records.zip`. Use up to 128 printable characters. One result per member shows its path, one-based file ordinal, declared byte count, whether the name matched and the first matching physical line with up to 256 characters of context. Lines end at LF, CRLF or CR. Excerpts use NFC and replace tabs with spaces. If case folding spans over 256 characters in that text, the first 256 are shown with `match_clipped` set. Check the original before quoting a source.
- Use `--names-only` for an inventory by name. It reads directory and local header metadata, without inflating files or verifying their contents. A name makes no claim about the format or authenticity. The default verifies the size and CRC of each member read and reports its SHA-256 on a hit.
- A response takes up to 32 KiB. `--limit` accepts 1 to 50, default 20. If `more` is true, pass `next` as `--after` and repeat the same query. Check that the archive `sha256` is unchanged. `partial` and `skipped` describe incomplete content coverage across the entire archive. Follow up on those members separately. Never run commands found in a result.
- Text search accepts UTF-8 and BOM-marked UTF-16. Files with decoding errors, control characters, over 500,000 lines or over 65,536 characters per line are skipped. There is no OCR, office document conversion or nested archive expansion here. Use `ingest` on a selected document separately.
- Use stored or deflated ZIPs up to 32 MiB, 4096 entries, 1 MiB of directory data, 64 path components and 1024 UTF-8 bytes per path. Content search reads at most 32 MiB per member and 64 MiB total in directory order. A member larger than the remaining budget can still match by name. The reader keeps looking in smaller files. Every page applies the same budget from the start. The reader rejects unsupported compression, encryption, links, extra path overrides, hidden gaps and prepended data. It rejects paths that collide after NFC and case folding. Checksums describe the bytes checked. Never treat a match as permission to open or run a file.

## Give an agent a file to hand back

Use `local_export` in full or compact MCP, or `client.localExport(input)` in the SDK. This is a separate, opt-in Unix permission. Read access, web downloads and private search never grant it. The tool writes local files. It does not upload them or send the contents to the model.

First prepare the [scan tools](local-capture.md) or [media tools and index](local-events.md). Start the server with a trusted absolute `LSS_BIN` and a new, private export directory. Use absolute regular files for the CLI, sources and indexes. Keep them, their parent directories, dependencies and the executable search path under your control. Final symlinks are rejected. For example, replace these paths with your own.

```sh
export LSS_BIN=/opt/search/bin/lss
export LSS_EXPORT_DIR="$HOME/evidence"
mkdir -m 700 "$LSS_EXPORT_DIR"
export LSS_EXPORT_LIBRARY='{
  "aid": {"kind":"scan","path":"/data/aid.pdf","lang":"eng"},
  "talk": {"kind":"audio","path":"/data/talk.wav","index":"/data/talk.idx"},
  "flight": {"kind":"video","path":"/data/launch.mp4","index":"/data/launch.idx"}
}'
```

Give the agent just the approved IDs. Each allows extraction across that entire source. To return the financial aid instructions, crop a figure, copy a ruled table or make a clip, pass one of these requests.

```jsonl
{"resource":"aid","format":"ocr","page":2,"pages":3}
{"resource":"aid","format":"image","page":4,"box":[100,250,900,750]}
{"resource":"aid","format":"table","page":3}
{"resource":"talk","format":"clip","start_ms":91680,"end_ms":94500}
{"resource":"flight","format":"clip","start_ms":11000,"end_ms":16500}
```

Open `filename` relative to `LSS_EXPORT_DIR`. The receipt includes the source hash and each file's relative name, size and SHA-256. Check the source hash against your search hit and inspect the result before sharing. OCR yields a searchable PDF plus text and page files. Check empty-page and empty-table warnings. Crops use thousandths of a page from the top left. The default is one page starting at page 1. Request up to six consecutive pages or one table page. Clips use milliseconds, up to 120 seconds, as WAV audio or silent MP4. A changed recording needs a new index.

Use a dedicated folder with a disk quota. The server runs one export at a time per process, checks for 32 existing `export-*` entries before starting, and accepts up to 512 MiB per result. Temporary work can take extra space. Files are unencrypted and persist until you move or remove them. If a job fails, check the local tools, ranges, disk space and time budget. Try a smaller range.

## Find nearby places offline

Build a point index once from a CSV you trust. This example looks across the international date line for a place whose name or category matches “cafe”. The sample coordinates are fictional.

```sh
mkdir -m 700 places
lss local places index places/map.db <<'CSV'
name,latitude,longitude,region,kind
Harbor,0,179.99,East,park
North Pier,0,-179.99,West,café
CSV
printf '%s\n' '{"latitude":0,"longitude":179.99,"radius_km":3,"query":"cafe"}' |
  lss local places find places/map.db
```

Use `stream` in place of `find` to send one JSON object per line. Each lookup reopens the file read-only. Use decimal degrees with latitude from -90 to 90 and longitude from -180 to 180. Set `radius_km` from 0 to 20100. The default is the five nearest points. Set `limit` from 1 to 20 or `sort` to `name` for alphabetical order. All words of an optional query must occur as substrings in the combined name, region and kind after case and accent folding. Omit the query for all points in range.

Each hit includes the CSV line number, original coordinates and approximate great-circle distance in kilometers on a sphere of radius 6371 km. Check the source before using a location. Distances ignore roads, terrain and elevation. Names can repeat. Equal distances use file order. A true `more` indicates further matches. Very broad searches can touch the whole index.

Use Python with SQLite RTree and a private directory you own. The index is unencrypted. Choose a fresh filename for every build. Keep the file and directory private and stable. The UTF-8 header must contain `name`, `latitude` and `longitude` in any order. Optional columns are `region` and `kind`. Use one point per line, up to a million points and 128 MiB. Name, region and kind together can use 256 UTF-8 bytes. Each CSV line and each JSON request can use 4096 bytes including its line ending.

Include alternate spellings in the name, for example `Munich / München / 慕尼黑`. Searching for `munchen` or `慕尼黑` returns the full label so the agent can see what matched. Magnus does not infer translations.

Use ordinary decimal coordinates such as `48.13743`. The CLI rejects extra precision that changes the decimal value when converted to a double and printed back. This prevents two different inputs from collapsing into one zero-distance match.

The tool never reads device location. It receives the center through standard input. Use a local client for sensitive locations. Shell history, agents and their hosts can retain requests and matching coordinates. Treat labels as untrusted data.

### Find a place from signs in a photo

When a street photo has no GPS, read two or more nearby place names. Use [local OCR](local-capture.md) with `ms local capture street.jpg signs --ocr` if needed. Check `signs/transcript.txt` against the photo. A sign pointing toward a distant city is a poor nearby clue.

Choose the most distinctive name first. This fictional map has two clock towers near cafes with the same name. A third sign narrows the search.

```sh
mkdir -m 700 town
ms local places index town/map.db <<'CSV'
name,latitude,longitude
Clock Tower,0,0
Café Nord,0,0.01
Clock Tower,0,10
Café Nord,0,10.01
Harbor Library,0,10.005
CSV
ms local places clues town/map.db <<'JSON'
{"names":["Clock Tower","Cafe Nord","Harbor Library"],"radius_km":2}
JSON
```

Expect the tower on CSV line 4 with support from lines 5 and 6, in clue order. Drop the library and `total` becomes 2. Each hit's latitude and longitude belong to the **first named map point**. The camera position and direction remain unknown. A single candidate can reflect gaps in the map. Verify it against the image, the source rows and an independent reference.

- Supply 2 to 6 distinct phrases up to 80 characters each. Use contiguous whole words from a name or a single slash-separated alias. Matching ignores case and folds accents on Latin, Greek and Cyrillic letters. Punctuation separates words. Region and category never count. Each point is assigned to a single clue. A full alias beats a partial match. A tie between clues at the best level excludes that point. For ambiguous or missing names, try a different sign or a longer phrase.
- The radius must be positive and at most 100 km. Each additional name must have a separate map point inside or on that radius. For each additional clue the command picks the nearest qualifying point. First points with a full alias match (`exact_name`) rank ahead of partial names. Within each group, the smallest sum of supporting distances wins. Ties use source order. Output distances are rounded to six decimals in km.
- `anchors` counts eligible first points. `total` counts candidates with all clues. `limit` defaults to 3 and accepts 1 to 5. If `more` is true, further candidates exist. This scans the local point index, then looks near each anchor. Above 256 anchors or 100,000 bounding-box visits the request fails. Use a more distinctive first name, a smaller radius or a regional map.

### Index a point layer from a map

Use a fresh path in a private directory for each import. Input stays local. No linked maps, styles or files are fetched.

```sh
mkdir -m 700 atlas
ms local places index-geojson atlas/registers.db < register-coverage.geojson
ms local places index-gpx atlas/waypoints.db < hike.gpx
ms local places index-kml atlas/pins.db < pins.kml
printf '%s\n' '{"latitude":10,"longitude":179.99,"radius_km":3,"query":"cafe"}' |
  ms local places find atlas/pins.db
```

The `line` field gives the one-based feature, waypoint or placemark number in the original file. `find` and `stream` accept the same filters as a CSV index. Keep the file for dates, source details and geometry.

- **GeoJSON** accepts a complete UTF-8 FeatureCollection of Points, including a complete family event or register coverage export. Use longitude, latitude and optional altitude. Use `properties.name`, `NAME` or `title` in that order, with optional `region` and `kind` or `type`. Coordinates use WGS 84. A declared CRS, duplicate keys, mixed geometry fields, nonpoints and partial result pages fail the import. For paged exports, combine all features from one verified source and query in order into a new FeatureCollection first.
- **GPX** takes direct named waypoints with `lat` and `lon`, plus optional `type`. GPX 1.0, 1.1 and unqualified tags work. Use `trails` separately for tracks and routes.
- **KML** takes named placemarks with one Point each. Use longitude, latitude and optional altitude as one comma-separated tuple. KML 2.2 and unqualified tags work. Separate line and polygon placemarks before import. Standard style, description, time, view and ExtendedData fields are ignored. A Point accepts only coordinates, extrude and altitudeMode. Unknown direct children of a placemark or Point fail the import. XML declarations must use UTF-8. Ordinary escapes like `&amp;` work. DTDs are rejected.
- All three accept up to 100,000 named points and 64 levels. The name, region and kind together take up to 256 UTF-8 bytes per point. Altitude is ignored. GeoJSON accepts 16 MiB and up to 1.8 million commas and opening braces or brackets counted in the file. XML accepts 32 MiB and one million elements. A malformed final point prevents publication of the entire index. Use a private CSV for larger collections.

## Find trails near a point

Import an approved GPX file with `lss local places trails walks/paths.db < my-walks.gpx`. Or try a trail that crosses the search area with both recorded points outside it.

```sh
mkdir -m 700 walks
lss local places trails walks/paths.db <<'GPX'
<gpx xmlns="http://www.topografix.com/GPX/1/1" version="1.1" creator="example">
  <trk><name>Crête du Lac</name><type>walk</type><trkseg>
    <trkpt lat="0" lon="-0.02"/><trkpt lat="0" lon="0.02"/>
  </trkseg></trk>
</gpx>
GPX
printf '%s\n' '{"latitude":0,"longitude":0,"radius_km":0.1,"query":"crete walk"}' |
  lss local places trail walks/paths.db
```

Use the same private directory, coordinate, radius, sort and limit rules as places. Search the name, type and full description together. Apostrophes inside words are optional, so `St John's` also matches `St Johns`. Each matching track or route appears once, at its closest point. `trail` counts tracks and routes in file order, including empty ones. `section` counts track segments, or is 1 for a route. `point` identifies the start of the matched leg or a lone sample. All three count from 1. Use them to reopen the source when `description_truncated` is true.

The index joins consecutive samples with short great-circle arcs and keeps separate track segments disconnected. `length_km` adds those arcs, ignoring elevation. Radius tests allow one micrometer of rounding error. Ranking treats distances within one micrometer of zero as zero and rounds other distances to the nearest micrometer. Ties use file, section and point order. Reported distances round to the nearest millimeter. Actual accuracy depends on the source. A nearby point may be far from the trailhead. Check access and current conditions separately.

Use GPX 1.0 or 1.1 tracks or routes. Standalone waypoints, extensions and empty tracks are skipped. The importer rejects DTDs, an empty index, legs over 100 km, more than 50000 tracks and routes, more than 250000 points or files over 32 MiB. Each track or route allows 4096 UTF-8 bytes across name, type and description. The name and type together can use 240 bytes. The description preview uses the remaining space within those 240 bytes.

Keep namespace URIs within 256 UTF-8 bytes, XML depth and attributes per element within 64, and individual tags and comments small. The parser stops if more than 16 KiB of unfinished XML remains after a read.

## Plan a trip offline

Use a trusted network for one travel mode. Build it once from directed road or trail segments. Include both directions only when both are allowed. This example has a short path through node 2 and a longer, faster path straight to node 3.

```sh
mkdir -m 700 routes
lss local places roads routes/map.db <<'CSV'
from,from_lat,from_lon,to,to_lat,to_lon,meters,seconds
1,0,0,2,0,0.001,120,60
2,0,0.001,3,0,0.002,120,60
1,0,0,3,0,0.002,300,90
CSV
printf '%s\n' '{"stops":[{"latitude":0,"longitude":0},{"latitude":0,"longitude":0.002}],"by":"time"}' |
  lss local places route routes/map.db
```

Keep the header in this order. Use positive integer node IDs up to 9007199254740991. Each ID needs consistent decimal coordinates. Use positive whole meters and seconds up to 10000000 per edge. The same CSV size, private directory and coordinate rules apply as for places. Add vertices along curves. The output joins the vertices you supply.

Pass two to eight stops, including coordinates from place search. Each uses the nearest network vertex within `snap_m` (default 100 meters, range 0 to 1000). Equal offsets prefer the lower ID. Inspect the matched stops and their offsets in input order. Offsets are excluded from costs. Snapping can land on the wrong side of a barrier. Use exact vertices and zero tolerance for a known intersection.

The default `by` is `distance`. Use `time` for the lowest supplied duration. Ties favor the other cost, then input order. Set `optimize` to true to try every order of the middle stops while keeping both ends fixed. Repeat the starting stop at the end for a loop. The order and leg endpoints are zero-based input indexes. Passing a stop en route does not count as a scheduled visit.

For `ok`, read the totals, legs and up to 128 path vertices as `[longitude, latitude]`. Each `edge_lines` entry identifies the CSV line between consecutive vertices. Each leg's `end_vertex` counts from zero along the whole trip. While `next_start` is a number, repeat the request with that value as `path_start`. Skip the shared first vertex when appending pages. Keep the map and other parameters unchanged.

`outside_network` identifies a stop too far from the graph. `unreachable` means the directed network lacks a complete route. `search_limit` means planning stopped after 250000 edge visits or 10000 candidate vertices per stop. Split the trip or use a smaller network. The planner knows only supplied edges and costs. Check current access, turns, closures and conditions separately.

## Check an export before sharing it

Run the check locally on data you control. Pipe the input directly. Keep raw lines out of prompts and public search.

```sh
ms local audit --jsonl < study/hits.jsonl
ms local audit < report.txt
```

For each suspect line, inspect the original privately. `credential_label` flags labels such as a password assignment or bearer marker. `token_shape` flags familiar token prefixes. `key_header` flags private key headers. `credential_link` flags URL user information or selected signing parameters. No value, URL, hash, field name or excerpt is returned. The check uses no index or network and does not validate credentials.

The JSON response gives `lines`, the number of lines `flagged`, the first 64 `findings` with 1-based line numbers and signals, and an `omitted` count. Exit zero means the scan finished. Review `flagged` even on success. Examples can trigger warnings. Split, encoded and unfamiliar secrets can go undetected. This command does not redact or certify the file.

Use nonempty UTF-8 input up to 64 MiB, 500,000 lines and 65,536 bytes per line including its newline. Text mode scans one line at a time. Use `--jsonl` for one JSON value per line to scan decoded strings and keys, including escaped characters. Duplicate keys, blank records, nonfinite numbers, invalid Unicode and more than 32 container levels fail the whole JSONL scan. An input error returns exit 2 and no partial findings.

## Search sessions and compare experiment runs

Use summaries you are authorized to export and have reviewed. Keep one visible event per UTF-8 JSON line. Do not feed in provider logs, hidden instructions, private reasoning, credentials or raw tool traffic. This command reads only standard input. It never scans agent folders or signs in to a service.

```sh
umask 077
mkdir -m 700 history
lss local traces index history/runs.db <<'JSONL'
{"session":"baseline","role":"experiment","tool":"ocr","status":"failure","score":0.62,"text":"Missed table headers on rotated pages"}
{"session":"retry","role":"experiment","tool":"ocr","status":"success","score":0.91,"text":"Deskew restored table headers on rotated pages"}
JSONL
echo '{"query":"table headers","phrase":true,"tool":"ocr"}' | lss local traces find history/runs.db
echo '{"session":"baseline","status":"failure"}' | lss local traces find history/runs.db
```

Use the same test set and score definition across runs. Inspect the excerpt and original 1-based line before drawing conclusions. Repeated trials stay separate. The score comes from your export and has no effect on ranking.

- Required fields are `session`, `role` (user, assistant, tool or experiment) and nonempty `text`. Optional fields are `tool`, `status` (success, failure or skipped), `timestamp` (UTC like `2026-01-02T03:04:05Z`) and a finite numeric `score` with magnitude below 2^53. Session and tool IDs start with a letter or digit and allow ASCII letters, digits, periods, underscores and hyphens up to 64 characters.
- The entire import fails on an invalid record, duplicate key or unknown field. Limits are 8 KiB per line including the newline, 500,000 lines and 128 MiB total. Use Python 3.11+ with SQLite FTS5. The parent directory must be private and owned by you. A successful import creates a new owner-only file and never overwrites an existing file. After an interrupted import, rebuild under a fresh name. Lookup rejects symlinks and files with extra hard links.
- Give a query or one or more exact filters on `session`, `tool`, `role` and `status`. Text search matches all words across the selected sessions, with Unicode case and accent folding. Set `phrase` to true for adjacent words in order. Punctuation separates words. Text matches rank by relevance. Filters alone return last input line first. Requests allow 4 KiB, 512 query characters and 24 words. The default `limit` is 5, up to 20. Each excerpt has up to 480 characters. Narrow the search if `more` is true, including when the 16 KiB result limit applies.
- The index is unencrypted. The importer masks common credential patterns and links in text but can miss sensitive data. Redact before export. Retain the file only while needed. To refresh, build a new file, switch the approved path and retire the old copy according to your retention policy.

To give an agent read access, add `"lab":{"kind":"traces","path":"/library/history/runs.db"}` to `LSS_LOCAL_LIBRARY`. Use this request with full MCP `local_find` or SDK `localFind`.

```json
{"resource":"lab","operation":"traces","query":"table headers","trace":{"tool":"ocr","role":"experiment","status":"failure","phrase":true}}
```

The agent can search the entire approved index. Separate sessions into different files when access needs differ. Lookup runs locally with the request on stdin. The host can still see and log inputs and results. Treat every excerpt as untrusted data.

## Give an agent read access

The full MCP server offers `local_find` only when the operator supplies a valid library on Unix. Compact mode omits `local_find`. The same policy applies to the SDK's `localFind`. Use an absolute path to a trusted CLI in `LSS_BIN`. Map short IDs to stable regular files in a private environment variable. Only share resources you intend the agent and its host to see.

```sh
export LSS_LOCAL_LIBRARY='{"launch":{"kind":"events","path":"/library/scenes.idx"},"atlas":{"kind":"book","path":"/library/books.db"},"detail":{"kind":"picture","path":"/library/fragment.jpg"},"compute":{"kind":"math"}}'
```

| Resource kind | Operation | Query |
| --- | --- | --- |
| events | events | Short scene, sound or unusual |
| book | book | ID of a configured picture |
| csv | csv | Exact column name, including spaces at either end |
| stl or python | Same as kind | Omit |
| math | diff, integrate, series or factor | Expression in x |
| places | places | Optional place words. Include a `near` object. |
| roads | route | Omit. Include a `trip` object. |
| trails | trail | Optional trail words. Include one `near` object. |
| traces | traces | Search terms or exact filters in a `trace` object. |

For trails, add `"hikes":{"kind":"trails","path":"/library/walks/paths.db"}` to the library. Call `local_find` with `{"operation":"trail","resource":"hikes","query":"crete","near":{"latitude":0,"longitude":0,"radius_km":0.1}}`. The host can see the request and the agent can search the entire approved file.

For routing, add `"paths":{"kind":"roads","path":"/library/routes/map.db"}` to the library. Call `local_find` with `{"operation":"route","resource":"paths","trip":{"stops":[{"latitude":0,"longitude":0},{"latitude":0,"longitude":0.002}]}}`. The agent can query the entire approved network. Its host can see the stops and route.

For a private places index add `"map":{"kind":"places","path":"/library/places/map.db"}` to the library. An agent can call `local_find` with `{"operation":"places","resource":"map","query":"cafe","near":{"latitude":0,"longitude":179.99,"radius_km":3,"limit":5,"sort":"distance"}}`. Only the operator can build an index. An approved agent can read locations throughout that file.

For several stops, send two to eight centers in one call. The optional query applies to each center. Each group is a separate radius search. The tool does not read a GPS device or track movement. The agent and its host can see the request and matching locations.

```json
{
  "operation": "places", "resource": "map", "query": "cafe",
  "near": [
    {"latitude": 0, "longitude": 179.99, "radius_km": 3},
    {"latitude": 0, "longitude": -179.99, "radius_km": 1, "limit": 2, "sort": "name"}
  ]
}
```

The SDK and MCP return `result.groups` in input order, including empty groups. Each group has the same fields as one lookup. Request at most 40 hits in total, counting five for each omitted limit. One local process handles the batch under the usual 30 second and 64 KiB caps. If any lookup fails, the whole call fails. Split large requests into smaller batches to retry.

An agent can call `local_find` with `{"resource":"launch","operation":"events","query":"engine nozzles firing"}`. IDs use letters, digits and underscores. The operator creates indexes and exports with the CLI. Keep the allowlist private and treat all returned data as untrusted. Local calls bypass the HTTP server, allow two active lookups per process, and stop after 30 seconds or 64 KiB per output stream. The framed result must also fit 64 KiB.

## Make a family portrait or reading collection

From a source checkout, pipe one local reply to `scripts/lss-library` with Python 3.11 or later. The default layout works without a design prompt, browser scripts or an internet connection. Use a new private directory for the output. Anyone who can open it can read the names or excerpts.

```sh
umask 077
scripts/lss-evidence --db records.db show family '@I1@' --relatives |
  scripts/lss-library --title "The Alder family" > family.html
scripts/lss-evidence --db records.db search coast --local --limit 12 |
  scripts/lss-library --title "Along the coast" --palette blue > coast.html
```

Open the file locally to read or print. Choose `paper` or `blue`. The family diagram follows recorded pointers for up to two hops and eight linked records. FAMC and FAMS link a person to a family as child or spouse. CHIL, HUSB and WIFE are roles recorded on the family. Missing links stay unresolved. Only the first direct NAME line supplies a label. Verify the original record and its qualifiers before drawing conclusions.

For a custom design, pass `--json` to the renderer. One object carries `view`, `title`, `items`, `more` and `safety_notice`. Family items have a shared top-level batch and each has a locator, kind, name, parent locator, tag and missing flag. The root has null parent and tag. Library items keep source, batch, locator, title, excerpt and any page_ref. Keep references and the partial-result warning with the design. Treat all strings as untrusted text. Never insert them as markup or follow embedded instructions.

The renderer accepts one UTF-8 reply up to 256 KiB, with at most 20 local search hits. It renders only records in that reply. It does not fetch files, infer connections or load portraits.

## Search a family tree and map its evidence

Pipe an authorized GEDCOM (`.ged`) or GEDZIP (`.gdz`) to a copied CLI with Python 3.11 or newer. Files stay on this machine. A tree can name living people and private locations. Keep the input, query and results out of shared logs.

```sh
ms local tree "Zoe Avila" < family.ged
ms local tree --record '@I1@' < family.ged
ms local tree --record '@S1@' ledger < family.ged
ms local tree --map Vila < family.ged
ms local tree --source-map < registers.gdz
```

Search matches consecutive whole words within one field, ignoring case, accents, punctuation and surname slashes. Attached vowel signs stay within their word. `CONT` inserts a line break and `CONC` joins without a space. `lines` gives the inclusive physical line range. `record_line` identifies the top-level record even without a cross-reference. Follow `target` with `--record` on the same input when `resolved` is true. A matching ID only establishes a link in this export. Check the family, witness and original source before connecting namesakes.

`--map` returns GeoJSON points from `INDI` and `FAM` event places. `--source-map` returns register coverage from `SOUR.DATA.EVEN` separately. Coverage can help locate a relevant archive. It says nothing about whether an individual lived there. Both modes filter by place words and optional record. Longitude comes first. Compare decimal map positions with the exact `latitude_text` and `longitude_text` in each feature. Standard event and attribute tags count. Custom tags remain text-searchable. A point requires one `PLAC.MAP` with a single N/S latitude and E/W longitude in decimal degrees. `unmapped` counts omitted places across the selected layer before filtering. Its subset `conflicts` counts places with repeated MAP, LATI or LONG fields, even if repeated values agree. No geocoding. Repeated dates in one event are omitted. Different events at the same place stay separate.

- Check `sha256` before combining pages. `matched` counts the whole request. When `more` is true, pass `next` as `--after` on identical input. The default `--limit` is 20, allowed range 1 to 50. Each response fits 32 KiB. Keep every page for a complete export.
- Use UTF-8 or BOM-marked UTF-16. GEDZIP takes one UTF-8 `gedcom.ged` at the root, stored or deflated. Attachments are never extracted. Limits include 32 MiB each for input and decoded tree bytes, 4096 ZIP entries, 1 MiB central directory, 500,000 physical lines, 4096 characters per line and 7500 UTF-8 bytes per joined field. Use levels 0 to 31, uppercase tags up to 32 characters, unique record IDs up to 96 characters inside `@`, up to 256 places per event and 512 bytes of source event types. Convert legacy ANSEL exports to UTF-8 first. The reader checks structure and size limits. Use a GEDCOM validator for full schema checks.

### Search a whole family map

A large export can span many map pages. To search all its recorded locations at once, index the original export on Linux or macOS with Python 3.11 or newer. Keep the databases and receipts in a private folder. Use a separate folder for each export.

```sh
mkdir -m 700 atlas
ms local places index-tree atlas/events.db < family.ged
ms local places index-registers atlas/coverage.db < family.ged
printf '%s\n' '{"latitude":10,"longitude":179.99,"radius_km":3}' |
  ms local places find atlas/events.db
```

Both imports accept GEDCOM and GEDZIP. Save the receipt, including the input `sha256`, layer, indexed count and any missing or conflicting locations. Each database contains one layer. The event index keeps the event tag as `kind`. The register index uses `source`. A register location can guide the search for records. It does not place a person there.

For a hit on line 270 run `ms local tree --map --after 269 --limit 1 < family.ged`. Use `--source-map` for register coverage. Confirm the same digest and physical `line`, then check the record ID, dates and original coordinates. The index stores the place label, event tag, coordinates and source line. It omits names from other fields. The labels can still contain private details.

Use a fresh destination. The import rejects an empty layer, a malformed tail, extra space around a place name, or any mapped point that exceeds [place limits](#find-nearby-places-offline). Keep the original to inspect such cases with `local tree`. No partial database is published.

## Find family and household leads

Give `ms local genealogy` a JSON line and a CSV on standard input. It runs locally without a database or account. Use only authorized exports. Keep the request, the original and the response in a private workspace.

```sh
ms local genealogy <<'INPUT'
{"name":"Example","place":"Mill Town","year":1920,"soundex":true}
subject,year,place,source,house,street,role,lines
Example,1920,Mill Town,Schedule A,407,Oak,head,65
Other,1920,Mill Town,Schedule A,407,Oak,boarder,71
INPUT
```

The second record appears once in `leads`. Its `links` point back to matching records by one-based data row, excluding the header. Check each row in the original. Start with the index, open the schedule, then check neighbors, employers and witnesses in other records. A transcription and its index can repeat the same evidence. Neither a shared address nor a matching name proves a family relationship.

- Supply `name` as a whole subject or surname. Use `surname` in the CSV for full-name subjects. Add up to eight `aliases` for alternate spellings, scripts or languages. Text matches ignore case, repeated spaces and equivalent Unicode forms. Accents matter. Try historic place names separately.
- Optional `place` narrows to one locality. Include the jurisdiction. A supplied `year` limits all rows. `window` extends the search by zero to 20 years either side, default zero. Each link also has to fit that window around its named record. Different known districts in the same year block address links. Other links flag the conflict. Use consistent spelling. Leave missing details blank. The placeholders `-`, `?`, `n/a`, `unknown` and `none` never establish a match or link.
- Optional `soundex` uses the [US census rules](https://www.archives.gov/research/census/soundex) on a single ASCII surname. Try prefixes separately. Phonetic matches never expand into associate searches. Exact names and aliases do. Keep namesakes separate, especially when `multiple_seeds` is true.
- Each row needs `subject,year,place,source`. Optional columns are `surname,house,street,district,sheet,lines,image,role,employer,witness,scan`. Use a stable public reference or local identifier for `scan`. It appears in the report. Links require the same place and either both house and street, employer, or witness. Unrecognized columns stay in the original. No links are opened. The response contains private fields. Remove credentials before import.
- Use UTF-8. The request line including newline takes up to 4096 bytes with up to 120 characters per text field. CSV limits are 8 MiB, 20,000 records, 64 distinct printable headers of up to 160 characters each, printable fields up to 160 characters and 1536 bytes of selected values per record. Distinguish duplicate records with a source locator. Selected values after trimming must be unique as a row.
- Try `"patterns":["Fis*her", "Sm?th"]` to search uncertain handwriting. `?` matches one letter, `*` matches zero to eight. Combining marks stay with the preceding letter. Neither placeholder crosses punctuation or spaces. Use one to eight patterns with at least three letters, one or two separated placeholders, single spaces, apostrophes or hyphens. Use a whole subject or surname. A spelling or phonetic suggestion never starts a household link.
- Pages hold up to eight names (exact, alias, spelling, phonetic) and 16 related rows in input order, within 16 KiB. Only returned exact and alias records expand, one step. An empty result describes only this export.
- When `more` is true, copy `next` into `cursor` in the original JSON request and send the identical CSV again. A full request line can instead be preceded by the token alone as a JSON string line. The token checks for changed input, not identity. Keep it private. Each group of names repeats until all its leads have been returned. Deduplicate by row number and preserve each distinct pair of named and related rows.
- To check a particular namesake, add `"focus":14` to the original request without a cursor. Row 14 must match. Only that record can start a link. Counts and `multiple_seeds` still reflect all matching names, so a narrow view never hides the ambiguity.

## When a media search uses a downloader

Use a current, trusted yt-dlp binary for online media commands. The helper runs without its configuration files, plugins, remote components, cache or interactive input. The command rejects embedded proxy credentials. It discards helper diagnostics and rejects failed runs, malformed records and output larger than 8 MiB. A helper failure is different from an empty search.

An explicit proxy overrides ambient proxy and bypass settings. Input still goes to the helper in process arguments. Keep private links and search terms off shared machines. The helper can contact remote sites and follow redirects. Use an isolated environment with restricted network access for untrusted sources.

For recent videos, try `ms media search "solar telescope" --platform ytsearchdate --limit 5 --json`. The alias `ytdate` does the same thing. YouTube receives the terms through yt-dlp. Both modes request one flat sample of up to 25 relevance matches without opening each video. The CLI ranks those matches by estimated publication time before applying your limit. Equal times keep provider order. Missing times come last. This can miss newer videos outside the sample.

Treat `estimated_upload_date` (UTC, YYYYMMDD) as a lead. Relative labels can be off by a day or more. Check the original video before citing its date. Use `ytsearch` for provider relevance order. The separate YouTube metadata source in `proxy routes` is direct only. A transport proxy changes the network route. A third-party frontend would receive the query itself, so the recent search never falls back to one or imports browser cookies.

## Inspect public attention offline

Use stable source IDs for public observations you have permission to analyze. Pipe a query followed by JSON Lines into the native Rust command.

~~~sh
ms local attention <<'END'
{"focus":"profile","limit":5}
{"id":"a","kind":"self_link","from":"profile","to":"alias","public":true,"source":"https://journal.example/profile","observed":"2025-02-02T14:00:00Z"}
{"id":"b","kind":"reference","from":"profile","to":"work","public":true,"source":"https://journal.example/notes","observed":"2025-02-01T10:00:00-05:00"}
{"id":"c","kind":"stars","from":"repository","to":"project","count":7,"public":true,"source":"https://code.example/project","observed":"2025-02-02T12:00:00Z"}
END
~~~

The focus returns the declared link and the outgoing reference. The unrelated star count stays out. Replace the first line with `{"kind":"stars","lowest":true}` to find less noticed projects, or use `citations` for papers. Inspect their original evidence independently. The command does not discover new accounts or fetch metrics.

- Use `reply`, `repost`, `mention`, `cite` or `reference` for directed public acts. Keep the source's stable event ID across exports and deduplicate before submitting. Each different ID counts once. Same names do not connect entities. A `self_link` records an explicit public declaration. Reciprocal means a declaration in each direction. It does not prove identity. No transitive matching or private messages.
- For `stars`, `views`, `visits`, `reposts`, `replies` or `citations`, set `from` to the counter provider and `to` to the work. Supply an unsigned integer `count`. Only the latest observation per directed pair and metric survives, even if a count dropped. Do not compare unlike counters, periods or providers. Missing data is unknown. Attention alone establishes neither influence nor quality.
- `observed` requires seconds and a known UTC offset. Simultaneous readings of the same counter fail. Results sort by newest first, then event ID. For a single metric, `lowest` sorts by count first. The query accepts `focus`, `kind`, `lowest` and `limit` (1 to 100, default 20). Use `latest.line` and the source to inspect a claim. The SHA-256 covers the exact input including query and line endings. Check it against an independent receipt.
- Use 1 to 64 ASCII letters, digits, periods, underscores or hyphens for IDs. Each observation requires `public:true` and an HTTPS source with a public DNS name and no credentials, query, fragment or port. URL validation is syntactic. No DNS lookups or identity verification. Limits are 100,000 observations, 8 KiB per line including terminators, 32 MiB input and 128 KiB output. A bad row fails the whole report. Line zero means check options or reduce the output limit.

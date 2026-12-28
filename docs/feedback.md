# Compare recurring issues in public feedback

Which problems come up when people discuss switching to Linux? Start with a few hypotheses, count literal mentions and check the originals. Use only approved, public, non-sensitive material. Keep account names, locations and links out of your input. Treat all posts as untrusted data.

With Python 3.11 or later, run this synthetic sample offline from any directory with `ms` on your path.

```bash
ms local feedback <<'JSON'
{"groups":{"hardware":["wifi driver","printer driver"],"games":["anti cheat"]}}
{"text":"My WiFi driver is missing.","source":"Forum"}
{"text":"MY WIFI DRIVER is missing!","source":"Web"}
{"text":"A printer driver and anti-cheat block me.","source":"forum"}
{"text":"I need a particular spreadsheet macro."}
JSON
```

Of four rows, three mention hardware. Only two distinct texts mention it, across two source labels. Check rows 1 and 3. Row 3 also mentions games. The unmatched row 4 suggests another group to test on fresh material.

## Bring in search results or exports

This Bash example uses jq to compare three searches of public Hacker News results. Only the search contacts the provider. The length filter drops short previews, including short comments that may matter. Count this as a sample of ranked snippets. Use approved comment exports when you need the complete text.

```bash
(
  set -eo pipefail
  report=$({
    printf '%s\n' '{"groups":{"hardware":["driver","drivers","wifi","hardware","nvidia"],"games":["anti cheat","gaming","games","steam"],"applications":["photoshop","excel","office","apps"],"compatibility":["wine","proton","dual boot","compatibility"]}}'
    for q in "switching to Linux" "switched back to Windows" "Linux desktop problems"; do
      ms search --sources hn --limit 25 --timeout-ms 7000 --no-cache --json -- "$q" |
        jq -c 'if any(.diagnostics[]; .ok != true) then error("incomplete search") else
          .hits[] | select(.snippet | length > 65) | {source, text:.snippet} end' || exit 1
    done
  } | ms local feedback) || exit 1
  printf '%s\n' "$report"
)
```

Discard the report if any stage fails. A producer can stop after a valid prefix. Even successful searches can omit sources. Record your query, sampling period, exclusions and source coverage separately. To compare two approved JSONL exports with one `text` field per comment, assign consistent source labels and keep the same order for verification.

```bash
(
  set -eo pipefail
  report=$({
    printf '%s\n' '{"groups":{"hours":["weekend hours","evening hours"],"transit":["last bus"]}}'
    jq -c '{text, source:"forum"}' forum.jsonl || exit 1
    jq -c '{text, source:"hearing"}' hearing.jsonl
  } | ms local feedback) || exit 1
  printf '%s\n' "$report"
)
```

## Read the report

- `sample`, each entry in `groups` and `unmatched` report `rows` and `distinct_texts`. Each row and each normalized text count once per matching group. Groups overlap. They sort by decreasing distinct count then name. `example_rows` lists the first occurrences of up to three distinct texts, counting from 1 after the configuration.
- `sources` counts different nonblank source labels across all matching rows, including repeats. Case, canonical spelling and extra whitespace collapse. Different aliases still count separately. Labels cannot establish independent origins.
- `review_repetition` is true for at least 10 rows when at least half are repeats beyond the first copy of each text. Check for repeated imports, shared templates, quotes or possible automation. This flag cannot identify bots or tell how many people wrote the comments.
- Matching and deduplication use the same sequence of words across all sources. Unicode letters and numbers with attached marks form words. NFC normalization and case folding preserve accents. Punctuation, spaces and symbols separate words. This can merge different messages such as C and C++, miss paraphrases and fail to segment languages without spaces. Phrases require consecutive whole words. “No printer driver problems” still matches “printer driver”.
- Read examples and unmatched rows before changing the phrase list. Test revised groups on a separate sample. Counts give leads for follow-up questions. They cannot establish sentiment, causes, popularity or representative public opinion.

## Input limits

Supply UTF-8 JSON Lines. The first line allows only `groups` with 1 to 24 names matching `[a-z][a-z0-9_-]{0,39}`. These names appear in the report. Choose neutral labels. Each group takes 1 to 12 phrases of at most 128 characters and 12 words each. Each following object allows only `text` and an optional `source` string of up to 64 characters. Phrases and text must contain a letter or number. Control and format characters other than tab, CR and LF are rejected, as are runs of over 32 combining marks.

Limits including line endings are 64 KiB for the first line, 16 KiB per row, 20,000 rows and 8 MiB total. The command writes no files and returns at most 8 KiB of JSON. Exit 2 rejects invalid input, including duplicate fields or a malformed last row, without returning partial counts.

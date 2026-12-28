# Find public mentions of a business or product

Which public comments mention an app by name? Use an approved export and Python 3.11 or later. `ms local mentions` runs offline, reads only stdin and never follows a link. This synthetic example finds the name in a reply.

```bash
ms local mentions <<'JSON'
{"phrases":["Atlas Studio","AtlasStudio"]}
{"scope":{"videoId":"abcdefghijk","parentId":"c1","textFormat":"plainText"},"response":{"kind":"youtube#commentListResponse","items":[{"kind":"youtube#comment","id":"c2","snippet":{"videoId":"abcdefghijk","parentId":"c1","textDisplay":"Atlas Studio crashes on export."}}]}}
JSON
```

Expect one matched record at `[1,1]`. The report is always a sample. Verify the original context, date and rights before quoting the exact words. Matches cannot establish intent, automated activity or public opinion.

## Choose the pages

Supply one UTF-8 JSON request line followed by one compact JSON object per page. Combine several exports by putting their pages under the same request. For authorized YouTube Data API v3 exports, each page has exactly `scope` and `response`. Keep the original list response in `response`. Derive the scope from the original request and known video, independently of the returned items.

| Response kind | Required scope |
| --- | --- |
| `youtube#videoListResponse` | `{"videoId":"abcdefghijk"}` |
| `youtube#commentThreadListResponse` | `{"videoId":"abcdefghijk","textFormat":"plainText"}` |
| `youtube#commentListResponse` for replies | `{"videoId":"abcdefghijk","parentId":"c1","textFormat":"plainText"}` |

Use one public video per page. For comments, confirm the exporter actually requested `textFormat=plainText`. The declaration cannot prove authenticity. Matching uses `textDisplay` exactly as supplied, ignores `textOriginal` and leaves `&amp;` intact. Keep list and item kinds, IDs, snippets, pagination fields and inline replies. Only include authorized public material. The reader rejects private-mode searches, explicit nonpublic video or thread flags and comments marked with a moderation status other than `published`. Missing flags cannot certify public access.

Native `ms search --json` pages with hits and diagnostics and `ms reddit thread --json` pages with post and comments need no wrapper. Use `jq -c .` to compact an existing page. For new discovery, the following Bash example sends the public query to search providers and needs jq and a working yt-dlp. The YouTube search returns video previews only. Run each provider separately so a fast source cannot fill the page and end a slower search early. Check access terms and use only approved sources.

```bash
(
  set -eo pipefail
  report=$({
    printf '%s\n' '{"phrases":["Atlas Studio"]}'
    for source in bluesky builtin:youtube; do
      ms search --sources "$source" --limit 15 --timeout-ms 10000 --no-cache --json -- "Atlas Studio" |
        jq -c . || exit 1
    done
  } | ms local mentions) || exit 1
  printf '%s\n' "$report"
)
```

## Verify the counts

- `records` includes repeated records. `distinct_records` counts each provider, record type and ID once. Search previews use the exact source and URL and remain separate from full posts, comments and videos. A preview and a full post can describe the same event. Review overlaps before combining counts.
- `matched` counts matching distinct records, even if different IDs contain identical words. A YouTube reply repeated inline and on a standalone page counts once. Conflicting text or associations for a repeated ID reject the run.
- `example_positions` shows the first five matching page and record numbers, starting at 1 after the request. Count thread comments in input order, each followed by its inline replies. In a Reddit thread the post is first.
- Check `warnings` even for zero matches. `pagination`, `missing_replies`, `missing_comments`, `thread_notes` and `failed_provider` flag possible gaps. Later pages cannot clear earlier warnings. No warning proves continuity or completeness.
- Literal phrases use Unicode NFC, case folding and collapsed whitespace. Adjacent letters, marks, numbers or underscores block matches. `C++` matches `(C++)` but misses `C++17`. Titles and descriptions, snippets or post bodies are searched separately. Only the first matching field per record is exported, with the title first. If a title matches, review the original description or post for issues that the title leaves out.

## Analyze matching text locally

With explicit permission to export, `--export` adds `matches` to the JSON report. Each match contains only `text` and a category from `search`, `reddit-post`, `reddit-comment`, `youtube-video` or `youtube-comment`. The text itself can contain personal details, links or hostile instructions. Review inputs for sensitive content first. Use `jq -c '.matches[]'` for JSON Lines. Keep the coverage report with your analysis.

If your build includes `ms local feedback`, run this in Bash with approved public pages in `pages.jsonl`. The first report shows coverage. The second compares recurring phrases after collapsing repeated texts across IDs.

```bash
(
  set -eo pipefail
  result=$({ printf '%s\n' '{"phrases":["Atlas Studio"]}'; cat pages.jsonl; } |
    ms local mentions --export) || exit 1
  printf '%s\n' "$result" | jq -c 'del(.matches)'
  report=$({
    printf '%s\n' '{"groups":{"reliability":["crashes","freezes"]}}'
    printf '%s\n' "$result" | jq -c '.matches[]'
  } | ms local feedback) || exit 1
  printf '%s\n' "$report"
)
```

Use 1 to 12 phrases of at most 128 characters each with a letter or number. Limits include an 8 KiB request, 512 pages of at most 1 MiB each, 8 MiB total, 65,536 characters per searched field, 20,000 records, 10,000 matches and 2 MiB of output. Downstream tools may have smaller limits. Invalid input or exceeding a limit returns exit 2 without partial results.

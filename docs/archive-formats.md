# Find torrent listings in the Internet Archive catalog

```sh
ms search 'NASA Apollo filetype:torrent' --sources archive --limit 5 --json
```

Use `ext:torrent` for the same search. Include 1 to 24 topic words. The catalog receives those terms and an Archive BitTorrent filter. The search checks the format labels returned with the records. It ignores a title or filename that merely mentions torrents.

Read the item page and `meta.file_formats` before following up. Search sends no requests to trackers or peers. It never opens the listed files. A format label alone cannot establish that a torrent is available, that the publisher owns the contents or that a file is safe. Check the publisher and reuse terms independently.

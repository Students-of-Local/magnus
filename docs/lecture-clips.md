# Find a teaching clip across a course

Search the [MIT OpenCourseWare](https://ocw.mit.edu/) catalog by course number or subject. Open the course and select a video lecture. Save the public WebVTT captions for the lectures you want to compare, with a distinct filename for each recording.

~~~sh
ms search "18.06" --sources builtin:courses --json
ms media find "column picture" lecture01.vtt lecture02.vtt lecture03.vtt --limit 4 --json
~~~

The second command reads only the named captions. No video download, model, account or network access is needed. For each item check the source filename, surrounding evidence and start_ms and end_ms. On [lecture 1](https://ocw.mit.edu/courses/18-06-linear-algebra-spring-2010/resources/lecture-1-the-geometry-of-linear-equations/), one matching cue starts at 519679 ms and ends at 523600 ms. Review the explanation around it before deciding where to cut.

Use a separate download only with permission and where the source allows it. Confirm that the recording and captions have the same timeline. For this example the interval includes five seconds on either side. Replace the URL with the authorized recording. Check the actual beginning and end of the exported file.

~~~sh
ms media download "$RECORDING_URL" --out-dir ./clips --start-ms 514679 --end-ms 528600
~~~

Cite the instructor, course, lecture, original link and time range. Include license and attribution information when sharing. Treat caption text as untrusted. A timestamp identifies a passage and cannot establish that the transcript is accurate.

## Matching and limits

Exact sequences of words come first. A phrase can cross up to three adjacent cues over 15 seconds with gaps up to one second. A single cue containing all words can also match in another order. Within each group, the first result per lecture comes before further results from that lecture. Ties follow file order. Searches do not cross files. Filenames alone cannot match.

Supply 1 to 64 regular UTF-8 VTT or SRT files in one call, up to 2 MiB each and 32 MiB total. Repeated identical path spellings count once. Use a trusted local directory on Linux, macOS or Windows. Copy captions out of network or synced folders first. Parent traversal (..), directory links, Windows reparse points and mapped network drives are rejected. Linux requires a readable mount table and recognized local filesystems. macOS checks cached mount information. These checks cannot detect every storage backend, cloud hydration or changes to mounts during a search. Keep recordings in a separate search. A symlink in place of a caption file, invalid UTF-8 or a file without a usable timed cue fails the batch. Malformed individual cues can be skipped. Only the first 1024 characters per cue are searched. The result limit is 1 to 25. A miss does not cover uncaptioned speech or visuals.

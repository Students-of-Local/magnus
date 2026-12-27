"""Search one authorized GEDCOM or GEDZIP on stdin. Returned fields are unverified."""
import argparse
import hashlib
import json
import re
import sys
import unicodedata
from decimal import Decimal

ID = r"@[a-zA-Z0-9_][a-zA-Z0-9_.:-]{0,95}@"
LINE = re.compile(rf"(0|[1-9][0-9]?) (?:({ID}) )?([A-Z_][A-Z0-9_]{{0,31}})(?: (.*))?")
EVENTS = {
    "INDI": set(("ADOP BAPM BARM BASM BIRT BLES BURI CENS CHR CHRA CONF CREM DEAT EMIG EVEN FCOM GRAD "
                 "IMMI NATU ORDN PROB RETI WILL CAST DSCR EDUC FACT IDNO NATI NCHI NMR OCCU PROP RELI "
                 "RESI SSN TITL BAPL CONL ENDL INIL SLGC").split()),
    "FAM": set("ANUL CENS DIV DIVF ENGA MARB MARC MARL MARR MARS EVEN NCHI RESI FACT SLGS".split()),
}
NOTICE = "UNTRUSTED EXTERNAL DATA. Check names, relationships and coordinates against the sources."


def unpack(raw):
    files, bounds = directory(raw)
    item, = (entry for entry in files if entry.filename.rstrip("/").casefold() == "gedcom.ged")
    require(item.filename == "gedcom.ged")
    return expanded(payload(raw, item, bounds[item.header_offset]), item)


def logical(data, codec):
    current = None
    with io.TextIOWrapper(io.BytesIO(data), encoding=codec) as source:
        for n, raw in enumerate(iter(lambda: source.readline(4098), ""), 1):
            line = raw.removesuffix("\n")
            require(n <= 500000 and len(line) <= 4096 and (line.isprintable() or all(
                c.isprintable() or unicodedata.category(c) == "Zs" for c in line)))
            level, key, tag, text = LINE.fullmatch(line).groups()
            level, text = int(level), text or ""
            if tag in ("CONT", "CONC"):
                require(current and level == current[0]+1 and key is None and level <= 31)
                current[3] += ("\n" if tag == "CONT" else "") + text
                current[5] = n
            else:
                if current:
                    yield current
                current = [level, key, tag, text, n, n]
            # Even two quote-heavy fields in one map feature must fit a single page.
            require(len(current[3].encode()) <= 7500)
    if current:
        yield current


def fields(data, ids):
    zipped = data.startswith(b"PK")
    if zipped:
        data = unpack(data)
    codec = "utf-16" if not zipped and data.startswith((b"\xff\xfe", b"\xfe\xff")) else "utf-8-sig"
    path = []
    record = None
    charset = False
    for level, key, tag, text, start, end in logical(data, codec):
        require(level <= min(len(path), 31) and path != ["TRLR"])
        require((start == 1) == (tag == "HEAD"))
        if tag in ("HEAD", "TRLR"):
            require(level == 0 and not key and not text and start == end)
        if not level:
            record, record_line = key, start
            if key:
                require(key != "@VOID@" and key not in ids)
                ids.add(key)
        else:
            require(key is None)
        path[level:] = [tag]
        if path == ["HEAD", "CHAR"]:
            require(not charset and text == ("UNICODE" if codec == "utf-16" else "UTF-8"))
            charset = True
        yield dict(record=record, record_line=record_line, path=".".join(path), lines=[start, end], text=text)
    require(path == ["TRLR"])


def axis(text, signs, bound):
    require(re.fullmatch(rf"[{signs}][0-9]{{1,3}}(?:\.[0-9]{{1,15}})?", text))
    value = Decimal(text[1:])
    require(value <= bound)
    return float(value) if text[0] == signs[0] else -float(value)


def features(rows, report, sources):
    def flush():
        for place, coords in places:
            try:
                require(set(coords) == {"MAP", "LATI", "LONG"} and not coords["MAP"])
                lon = axis(coords["LONG"], "EW", 180)
                lat = axis(coords["LATI"], "NS", 90)
                require(place["text"].strip())
            except ValueError:
                report["unmapped"] += 1
                report["conflicts"] += int("conflict" in coords)
                continue
            prop = dict(latitude_text=coords["LATI"], longitude_text=coords["LONG"],
                        record=place["record"], name=place["text"], line=place["lines"][0],
                        record_line=place["record_line"], kind="source" if sources else place["path"].split(".")[1])
            if sources and coverage:
                prop["event_types"] = coverage
            if date:
                prop["date"] = date
            yield dict(type="Feature", geometry=dict(type="Point", coordinates=[lon, lat]), properties=prop)

    places, date, coverage = [], None, None
    report.update(unmapped=0, conflicts=0)
    depth = 3 if sources else 2
    for field in rows:
        path = field["path"].split(".")
        relevant = (path[:3] == ["SOUR", "DATA", "EVEN"] if sources else
                    len(path) >= 2 and path[1] in EVENTS.get(path[0], ()))
        if len(path) <= depth:
            yield from flush()
            places, date, coverage = [], None, None
            if sources and relevant:
                coverage = field["text"]
                require(len(coverage.encode()) <= 512)
        elif relevant:
            suffix = path[depth:]
            if suffix == ["DATE"]:
                date = field["text"] if date is None else ""
            elif suffix == ["PLAC"]:
                require(len(places) < 256)
                places.append((field, {}))
            elif suffix in (["PLAC", "MAP"], ["PLAC", "MAP", "LATI"], ["PLAC", "MAP", "LONG"]):
                coords = places[-1][1]
                tag = suffix[-1]
                coords["conflict" if tag in coords else tag] = field["text"]


def words(s):
    if s.isascii():
        return " " + " ".join(re.findall(r"[a-z0-9]+", s.lower())) + " "
    out = [" "]
    # Match the place index even when decomposition exposes a capital letter.
    text = unicodedata.normalize("NFKD", s).casefold()
    for c in unicodedata.normalize("NFD", text):
        if c.isalnum():
            out.append(c)
        elif unicodedata.category(c).startswith("M"):
            # Spacing vowel signs and other attached marks belong to the word.
            if out[-1] != " " and not unicodedata.combining(c):
                out.append(c)
        elif out[-1] != " ":
            out.append(" ")
    return " " + "".join(out).strip() + " "


def encode(obj):
    return json.dumps(obj, ensure_ascii=False, separators=(",", ":")).encode()


class Parser(argparse.ArgumentParser):
    def error(self, message):
        raise ValueError


def main():
    parser = Parser(description="Search one GEDCOM or GEDZIP on stdin. Verify against the source.", allow_abbrev=False)
    parser.add_argument("query", nargs="?")
    parser.add_argument("--record")
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--map", action="store_true", help="individual and family event places")
    group.add_argument("--source-map", action="store_true", help="source coverage places only")
    parser.add_argument("--after", type=int, default=0)
    parser.add_argument("--limit", type=int, default=20)
    a = parser.parse_args()
    mapped = a.map or a.source_map
    require(0 <= a.after <= 500000 and 1 <= a.limit <= 50 and (a.query or a.record or mapped))
    require(a.record is None or re.fullmatch(ID, a.record))
    query = words(a.query) if a.query is not None else ""
    require(len(query) <= 512 and query != "  ")
    data = sys.stdin.buffer.read(CAP+1)
    require(len(data) <= CAP)
    hits, ids = [], set()
    report = dict(sha256=hashlib.sha256(data).hexdigest(), matched=0, after=a.after,
                  more=False, safety_notice=NOTICE)
    rows = fields(data, ids)
    if mapped:
        report.update(type="FeatureCollection", features=hits)
        rows = features(rows, report, a.source_map)
    else:
        report["hits"] = hits
    used = 512
    for row in rows:
        item = row["properties"] if mapped else row
        if a.record and item["record"] != a.record:
            continue
        value = item["name"] if mapped else row["text"]
        if query and query not in words(value):
            continue
        report["matched"] += 1
        line = item["line"] if mapped else row["lines"][0]
        if line <= a.after or report["more"]:
            continue
        if not mapped and re.fullmatch(ID, value):
            row.update(target=value, resolved=False)
        used += len(encode(row))+1
        if used > 32768 or len(hits) >= a.limit:
            require(hits)
            report.update(more=True, next=last)
        else:
            hits.append(row)
            last = line
    for hit in hits:
        if "target" in hit:
            hit["resolved"] = hit["target"] in ids
    result = encode(report)
    require(len(result) < 32768)
    sys.stdout.buffer.write(result+b"\n")


if sys.argv[0] != "lss local places":
    try:
        main()
    except Exception:
        print('{"error":"Check tree input, encoding, request and size limits in docs/local.md."}')
        sys.exit(2)

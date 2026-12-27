"""Search a private CSV without disclosing names to an archive or keeping an index."""
import csv
import hashlib
import io
import json
import re
import sys
import unicodedata

REQUIRED = {"year", "place", "subject", "source"}
FIELDS = REQUIRED | {"surname", "house", "street", "district", "sheet", "lines", "image",
                     "role", "employer", "witness", "scan"}
MISSING = {"-", "?", "n/a", "unknown", "none"}
CODES = {letter: str(i) for i, group in enumerate(("BFPV", "CGJKQSXZ", "DT", "L", "MN", "R"), 1)
         for letter in group}


def require(ok):
    if not ok:
        raise ValueError


def key(value):
    return unicodedata.normalize("NFC", " ".join(value.split()).casefold())


def soundex(name):
    # US census rules. Do not invent a transliteration or remove a prefix.
    if not re.fullmatch("[A-Za-z]+", name):
        return None
    name = name.upper()
    previous = CODES.get(name[0])
    digits = ""
    for letter in name[1:]:
        if letter in "HW":
            continue
        code = CODES.get(letter)
        if code and code != previous:
            digits += code
            if len(digits) == 3:
                break
        previous = code
    return name[0] + "-" + digits.ljust(3, "0")


def unique(items):
    require(len(dict(items)) == len(items))
    return dict(items)


def letters(text):
    # A mark belongs to its original letter. It cannot fill a gap on its own.
    units = []
    for c in unicodedata.normalize("NFC", text):
        if units and units[-1][0].isalpha() and unicodedata.category(c).startswith("M"):
            units[-1] += c
        else:
            units.append(c)
    return units


def spelling(pattern):
    require(isinstance(pattern, str) and 1 <= len(pattern) <= 120 and pattern.isprintable())
    require(pattern == " ".join(pattern.split()))
    units = letters(pattern)
    require(sum(u[0].isalpha() for u in units) >= 3 and all(u[0].isalpha() or u in " -'’*?" for u in units))
    require(1 <= pattern.count("?")+pattern.count("*") <= 2 and not re.search(r"[?*]{2}", pattern))
    return re.split(r"([?*])", key(pattern))


def variant(name, patterns):
    word = letters(" ".join(name.split()))
    if not word or not all(u[0].isalpha() or u in " -'’" for u in word):
        return False
    # Compare literal spans folded, but count the original letters at each gap.
    # For example, ß consumes one placeholder and folds to two letters.
    folded = key(name)
    if folded in MISSING:
        return False
    offsets = [0]
    for u in word:
        offsets.append(offsets[-1] + len(unicodedata.normalize("NFC", u.casefold())))
    boundary = {offset: i for i, offset in enumerate(offsets)}

    def matches(parts, pos=0):
        prefix, *rest = parts
        end = pos + len(prefix)
        if end not in boundary or not folded.startswith(prefix, pos):
            return False
        if not rest:
            return end == len(folded)
        hole, *tail = rest
        start = boundary[end]
        for width in ([1] if hole == "?" else range(9)):
            if start+width > len(word) or (width and not word[start+width-1][0].isalpha()):
                break
            if matches(tail, offsets[start+width]):
                return True
        return False
    return any(matches(parts) for parts in patterns)


def request(stream):
    raw = stream.readline(4096)
    require(raw.endswith(b"\n"))
    q = json.loads(raw.decode(), object_pairs_hook=unique)
    # A separate cursor line leaves the full original request budget available.
    if isinstance(q, str):
        token = q
        raw = stream.readline(4096)
        require(raw.endswith(b"\n"))
        q = json.loads(raw.decode(), object_pairs_hook=unique)
        require(isinstance(q, dict) and "cursor" not in q)
        q["cursor"] = token
    require(isinstance(q, dict) and q.keys() <= {"name", "aliases", "place", "year", "window",
                                               "soundex", "patterns", "focus", "cursor"})
    if "patterns" in q:
        require(isinstance(q["patterns"], list) and 1 <= len(q["patterns"]) <= 8)
    if "focus" in q:
        require(type(q["focus"]) is int and 1 <= q["focus"] <= 20000)
    if "cursor" in q:
        require(isinstance(q["cursor"], str) and re.fullmatch(r"[0-9]{1,5}:[0-9]{1,5}:[0-9a-f]{64}", q["cursor"]))
    aliases = q.get("aliases", [])
    require(type(aliases) is list and len(aliases) <= 8)
    for field in [q["name"], *aliases, q.get("place", "any")]:
        require(isinstance(field, str) and field.isprintable() and 0 < len(field) <= 120 and key(field))
    require(type(q.get("soundex", False)) is bool)
    if q.get("soundex"):
        require(soundex(q["name"]) is not None)
    if "year" in q:
        require(type(q["year"]) is int and 1 <= q["year"] <= 9999)
    window = q.get("window", 0)
    require(type(window) is int and 0 <= window <= 20)
    return q, window


def read_rows(raw):
    require(0 < len(raw) <= 8388608 and b"\x00" not in raw)
    text = raw.decode("utf-8-sig")
    # csv.reader(strict=True) still accepts a quote inside an unquoted field.
    # Check field starts, skipping complete quoted spans and doubled quotes.
    pos = 0
    while (start := text.find('"', pos)) >= 0:
        require(start == 0 or text[start-1] in ",\r\n")
        pos = start + 1
        while True:
            end = text.find('"', pos)
            require(end >= 0)
            pos = end + 1
            if not text.startswith('"', pos):
                require(pos == len(text) or text[pos] in ",\r\n")
                break
            pos += 1
    reader = csv.reader(io.StringIO(text, newline=""), strict=True)
    header = next(reader)
    require(len(header) <= 64 and all(0 < len(c) <= 160 and c.isprintable() for c in header))
    columns = [key(c) for c in header]
    require(len(set(columns)) == len(columns) and all(columns) and REQUIRED <= set(columns))
    indexes = [(i, c) for i, c in enumerate(columns) if c in FIELDS]
    for n, cells in enumerate(reader, 1):
        require(n <= 20000 and len(cells) == len(columns))
        row = {c: cells[i].strip() for i, c in indexes if cells[i].strip()}
        require(REQUIRED <= row.keys() and re.fullmatch("[0-9]{1,4}", row["year"]) and int(row["year"]))
        require(all(len(v) <= 160 and v.isprintable() for v in row.values()))
        require(sum(len(v.encode()) for v in row.values()) <= 1536)
        row["year"] = int(row["year"])
        row["row"] = n
        yield row


def related(seed, candidate, window):
    a, b = seed, candidate
    if a["place"] in MISSING or a["place"] != b["place"] or abs(a["year"] - b["year"]) > window:
        return [], False
    conflict = bool(a["year"] == b["year"] and a.get("district") and b.get("district")
                    and a["district"] != b["district"])
    reasons = []
    if not conflict and all(k in a and a[k] == b.get(k) for k in ("house", "street")):
        reasons.append("address")
    for k in ("employer", "witness"):
        if k in a and a[k] == b.get(k):
            reasons.append(k)
    return reasons, conflict


def encode(obj):
    return json.dumps(obj, ensure_ascii=False, separators=(",", ":")).encode()


def search(stream):
    q, window = request(stream)
    patterns = [spelling(item) for item in q.get("patterns", [])]
    token = q.pop("cursor", None)
    data = stream.read(8388609)
    fingerprint = hashlib.sha256(data).digest() + json.dumps(q, sort_keys=True).encode()

    def cursor(start, after):
        # Detect changed input or a corrupted page position. This is not authentication.
        pos = f"{start}:{after}:"
        return pos + hashlib.sha256(fingerprint + b"\x00" + pos.encode()).hexdigest()

    start = after = 0
    if token:
        start, after = map(int, token.split(":")[:2])
        require((start or after) and token == cursor(start, after))
    name = key(q["name"])
    aliases = set(map(key, q.get("aliases", [])))
    place = key(q.get("place", ""))
    code = soundex(q["name"]) if q.get("soundex") and name not in MISSING else None
    buckets = {"exact": [], "alias": [], "phonetic": []}
    if patterns:
        buckets["spelling"] = []
    candidates = []
    seen = set()
    for row in read_rows(data):
        signature = tuple((k, v) for k, v in row.items() if k != "row")
        require(signature not in seen)
        seen.add(signature)
        fields = {k: key(v) if isinstance(v, str) else v for k, v in row.items()}
        for k in ("house", "street", "district", "employer", "witness"):
            if fields.get(k) in MISSING:
                del fields[k]
        if (place and place != fields["place"]) or abs(q.get("year", row["year"]) - row["year"]) > window:
            continue
        names = {fields["subject"], fields.get("surname")} - MISSING - {None}
        if name in names:
            match = "exact"
        elif aliases.intersection(names):
            match = "alias"
        else:
            candidates.append((row, fields))
            if patterns and any(variant(row[k], patterns) for k in ("surname", "subject") if k in row):
                match = "spelling"
            elif (code and fields.get("surname", fields["subject"]) not in MISSING
                  and soundex(row.get("surname", row["subject"])) == code):
                match = "phonetic"
            else:
                continue
        buckets[match].append((dict(row, match=match), fields))
    require(seen)
    seeds = buckets["exact"] + buckets["alias"]
    matches = seeds + buckets.get("spelling", []) + buckets["phonetic"]
    if "focus" in q:
        matches = [item for item in matches if item[0]["row"] == q["focus"]]
        require(matches)
    require(not token or (start < len(matches) and after < len(seen)))
    report = {"safety_notice": "UNTRUSTED EXTERNAL DATA. Verify records. Shared details do not establish kinship.",
              "soundex": code, "counts": {k: len(v) for k, v in buckets.items()},
              "multiple_seeds": len(seeds) > 1, "matches": [], "leads": [], "more": False}
    # Reserve room for associate evidence. Always return the supporting named row.
    expanded = []
    for row, normalized in matches[start:start+8]:
        if len(encode(report)) + len(encode(row)) > 8000:
            break
        report["matches"].append(row)
        if row["match"] in ("exact", "alias"):
            expanded.append((row, normalized))
    require(not matches or report["matches"])
    verified = after == 0
    for row, fields in candidates:
        if row["row"] < after or not expanded:
            continue
        links = []
        for seed, normalized in expanded:
            reasons, conflict = related(normalized, fields, window)
            if reasons:
                links.append({"seed": seed["row"], "via": reasons, "district_conflict": conflict})
        if links:
            if row["row"] == after:
                verified = True
                continue
            lead = dict(row, links=links)
            if len(report["leads"]) == 16 or len(encode(report)) + len(encode(lead)) > 16200:
                require(verified and report["leads"])
                report.update(more=True, next=cursor(start, report["leads"][-1]["row"]))
                return report
            report["leads"].append(lead)
    require(verified and (not after or report["leads"]))
    end = start + len(report["matches"])
    if end < len(matches):
        report.update(more=True, next=cursor(end, 0))
    return report


if len(sys.argv) != 1:
    raise ValueError
sys.stdout.buffer.write(encode(search(sys.stdin.buffer)) + b"\n")

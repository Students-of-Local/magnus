"""Read explicit claims only. Uses zip_input.py for bounded in-memory DOCX parts."""
import hashlib
import json
import os
import sys
from xml.etree.ElementTree import TreeBuilder
from xml.parsers import expat

RDF = "http://www.w3.org/1999/02/22-rdf-syntax-ns#\x1f"
BASE = "http://www.w3.org/XML/1998/namespace\x1fbase"
SOURCE = "http://iptc.org/std/Iptc4xmpExt/2008-02-29/\x1fDigitalSourceType"
TOOL = "http://ns.adobe.com/xap/1.0/\x1fCreatorTool"
PREFIX = "http://cv.iptc.org/newscodes/digitalsourcetype/"
TYPES = {PREFIX+"trainedAlgorithmicMedia": "generated",
         PREFIX+"compositeWithTrainedAlgorithmicMedia": "edited"}
NOTICE = "Untrusted declarations. No signature or authorship verified. Missing evidence proves nothing."


def blank(value):
    return not (value or "").strip(" \t\r\n")


class Budget:
    remaining = 1 << 20
    elements = 20000

    def xml(self, data, encoding="UTF-8"):
        self.remaining -= len(data)
        require(self.remaining >= 0)
        tree = TreeBuilder()
        depth = 0

        def start(name, attrs):
            nonlocal depth
            self.elements -= 1
            depth += 1
            require(self.elements >= 0 and depth <= 64)
            tree.start(name, attrs)

        def end(name):
            nonlocal depth
            depth -= 1
            tree.end(name)

        parser = expat.ParserCreate(encoding, "\x1f")
        parser.StartDoctypeDeclHandler = lambda *_: require(False)
        parser.StartNamespaceDeclHandler = lambda _, uri: require(len(uri or "") <= 256)
        parser.StartElementHandler, parser.EndElementHandler = start, end
        parser.CharacterDataHandler = tree.data
        parser.Parse(data, True)
        return tree.close()


def jpeg(raw):
    require(raw.startswith(b"\xff\xd8") and raw.endswith(b"\xff\xd9"))
    header = b"http://ns.adobe.com/xap/1.0/\0"
    at, frame = 2, set()
    for _ in range(4096):
        require(raw[at] == 255)
        while raw[at] == 255:
            at += 1
        marker, size = struct.unpack_from(">BH", raw, at)
        require(marker >= 0xc0 and not 0xd0 <= marker <= 0xd9 and size >= 2)
        end = at+1+size
        require(end <= len(raw)-2)
        data = raw[at+3:end]
        if marker == 0xc0:
            require(not frame and data[0] == 8 and all(struct.unpack_from(">HHB", data, 1)))
            require(len(data) == 6+3*data[5])
            for sampling, table in zip(data[7::3], data[8::3]):
                require(1 <= sampling >> 4 <= 4 and 1 <= sampling & 15 <= 4 and table < 4)
            frame = set(data[6::3])
            require(len(frame) == data[5])
        elif marker == 0xda:
            require(1 <= data[0] <= 4 and len(data) == 4+2*data[0] and end < len(raw)-2)
            require(all(t in (0, 1, 16, 17) for t in data[2:-3:2]))
            scan = set(data[1:-3:2])
            require(len(scan) == data[0] and scan <= frame and data[-3:] == b"\0\x3f\0")
            return
        elif marker < 0xd0:
            require(marker == 0xc4)  # Huffman tables only, no other frame types.
        elif marker == 0xe1 and data.startswith(header):
            yield data[len(header):]
        at = end
    raise ValueError


def png(raw):
    require(raw.startswith(b"\x89PNG\r\n\x1a\n"))
    at, pixels = 8, False
    for i in range(4096):
        size, tag = struct.unpack_from(">I4s", raw, at)
        end = at+8+size
        crc, = struct.unpack_from(">I", raw, end)
        require(crc == zlib.crc32(raw[at+4:end]) and (tag == b"IHDR") == (i == 0))
        data = raw[at+8:end]
        if tag == b"IHDR":
            width, height, depth, color, compression, filtering, interlace = struct.unpack(">IIBBBBB", data)
            depths = {0: (1,2,4,8,16), 2: (8,16), 3: (1,2,4,8), 4: (8,16), 6: (8,16)}
            require(0 < width < 2**31 and 0 < height < 2**31 and depth in depths[color])
            require(compression == filtering == 0 and interlace <= 1)
        elif tag == b"IDAT":
            pixels |= size > 0
        elif tag == b"IEND":
            require(pixels and not size and end+4 == len(raw))
            return
        elif tag == b"iTXt" and data.startswith(b"XML:com.adobe.xmp\0"):
            flags = data[18:20]
            require(flags in (b"\0\0", b"\1\0"))
            if flags == b"\0\0":
                _, _, packet = data[20:].split(b"\0", 2)
                yield packet
        at = end+4
    raise ValueError


def properties(root):
    if root.tag == "adobe:ns:meta/\x1fxmpmeta":
        if BASE in root.attrib:
            return
        graphs = [child for child in root if child.tag == RDF+"RDF"]
        if len(graphs) != 1:
            return
        root = graphs[0]
    if root.tag != RDF+"RDF" or BASE in root.attrib:
        return
    for desc in root:
        if desc.tag != RDF+"Description" or BASE in desc.attrib or desc.get(RDF+"about") != "":
            continue
        if any(k.startswith(RDF) and k != RDF+"about" for k in desc.attrib):
            continue
        yield from desc.items()
        for field in desc:
            value = None
            if not len(field):
                if not field.attrib:
                    value = field.text
                elif len(field.attrib) == 1 and blank(field.text):
                    value = field.get(RDF+"resource")
            yield field.tag, value


def image(packets):
    budget, claims, evidence = Budget(), set(), set()
    for packet in packets:
        for field, value in properties(budget.xml(packet)):
            if field == SOURCE:
                claims.add(TYPES.get(value))
                if value in TYPES:
                    evidence.add("iptc:DigitalSourceType/"+value[len(PREFIX):])
            if field == TOOL and value in ("Midjourney", "Adobe Firefly", "DALL-E"):
                evidence.add("xmp:CreatorTool/"+value)
    return ("conflicting" if len(claims) > 1 else next(iter(claims), None)), sorted(evidence)


def disclosure(text, location):
    text = text.strip(" \t")
    for template, label in (("generated by", "generated"), ("edited with", "edited")):
        for noun in ("text", "document"):
            if text == f"This {noun} was {template} AI.":
                return label, [f"{location}/{noun}/{label}"]
    return None, []


def docx(raw):
    files, bounds = directory(raw)
    require(min(bounds) == 0 and len({f.filename.lower() for f in files}) == len(files))
    parts, budget = {f.filename: f for f in files}, Budget()

    def part(name):
        f = parts[name]
        require(f.file_size <= budget.remaining)
        return budget.xml(expanded(payload(raw, f, bounds[f.header_offset], strict=True), f), encoding=None)

    ns = "http://schemas.openxmlformats.org/"
    rel = ns+"package/2006/relationships\x1f"
    ct = ns+"package/2006/content-types\x1f"
    w = ns+"wordprocessingml/2006/main\x1f"
    main = "word/document.xml"
    rels = part("_rels/.rels")
    require(rels.tag == rel+"Relationships")
    link, = [r for r in rels if r.tag == rel+"Relationship" and
             r.get("Type") == ns+"officeDocument/2006/relationships/officeDocument"]
    require(link.get("TargetMode", "Internal") == "Internal" and link.get("Target") in (main, "/"+main))
    types = part("[Content_Types].xml")
    require(types.tag == ct+"Types")
    overrides = [e for e in types if e.tag == ct+"Override" and e.get("PartName", "").lower() == "/"+main]
    entry, = overrides or [e for e in types if e.tag == ct+"Default" and e.get("Extension", "").lower() == "xml"]
    require(entry.get("ContentType") == "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml")
    doc = part(main)
    require(doc.tag == w+"document")
    body, = [b for b in doc if b.tag == w+"body"]
    if not len(body) or body[0].tag != w+"p":
        return None, []
    p = body[0]
    if not blank(body.text) or not blank(p.tail):
        return None, []

    def simple(node, tag):
        return blank(node.text) and all(
            c.tag == w+tag and blank(c.tail) for c in node)

    if not simple(p, "r") or not all(simple(r, "t") and all(not len(t) for t in r) for r in p):
        return None, []
    return disclosure("".join(t.text or "" for r in p for t in r), "word/document.xml/p1")


def inspect(mode, raw):
    if mode == "text":
        require(b"\0" not in raw)
        text = raw.decode("utf-8-sig").lstrip(" \t\r\n")
        end = min((n for n in (text.find("\n"), text.find("\r")) if n >= 0), default=len(text))
        return disclosure(text[:end], "first_nonempty_line")
    if mode == "docx":
        return docx(raw)
    return image({"png": png, "jpeg": jpeg}[mode](raw))


mode, = sys.argv[1:]
require(mode in ("text", "docx", "jpeg", "png"))
if os.name == "posix":
    require(os.get_blocking(0))
# Buffered stdin may consume part of the next record beyond the overflow probe.
stream = io.BytesIO()
while stream.tell() <= 16 << 20:
    block = os.read(0, min(65536, (16 << 20)+1-stream.tell()))
    if not block:
        break
    stream.write(block)
raw = stream.getvalue()
require(0 < len(raw) <= 16 << 20)
claim, evidence = inspect(mode, raw)
print(json.dumps(dict(format=mode, verified=False, claim=claim or "unknown", evidence=evidence,
                      sha256=hashlib.sha256(raw).hexdigest(), safety_notice=NOTICE)))

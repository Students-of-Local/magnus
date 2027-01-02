"""Check a copied CLI in isolation. No downloads, models or optional packages."""
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def check_files(d, root, binary, private):
    def call(*args, fail=False, runtime=sys.executable):
        p = subprocess.run([binary, "--json", "--config", private, "local", *args],
                           env=dict(os.environ, PYTHONPATH=d, LSS_LOCAL_PYTHON=str(runtime),
                                    LSS_MEDIA_PYTHON=str(runtime)), cwd=root, capture_output=True, timeout=10)
        assert bool(p.returncode) == fail and not p.stderr and b"PRIVATE" not in p.stdout, p
        return json.loads(p.stdout)
    import struct
    def inspect(mode, data, *args, fail=False):
        sample = root / "PRIVATE.data"
        sample.write_bytes(data)
        out = call("inspect", mode, sample, *args, fail=fail)
        if fail:
            assert set(out) == {"error"}
        else:
            assert out["sha256"] == hashlib.sha256(data).hexdigest()
            return out["result"]

    for codec, term in (("utf8", "AA"), ("hex", "4141"), ("base64", "QUE=")):
        assert inspect("bytes", b"AAA", codec, term)["locations"] == [0, 1]
    assert not inspect("bytes", b"A"*64, "utf8", "A")["more"]
    assert inspect("bytes", b"A"*1024, "utf8", "A"*1024)["locations"] == [0]
    inspect("bytes", b"AA", "utf8", "A"*1025, fail=True)
    filled = inspect("bytes", b"\0" * 65, "hex", "00")
    assert filled["locations"] == list(range(64)) and filled["more"]
    for codec, term in (("hex", "41 41"), ("hex", "f"), ("base64", "QUF="), ("utf8", "")):
        inspect("bytes", b"PRIVATE", codec, term, fail=True)
    asm = b"; call\n # call\nentry: CALL target\ncallx\n  MOV call\ncall # comment"
    assert inspect("asm", asm, "call")["locations"] == [3, 6]
    inspect("asm", b"call x\0", "call", fail=True)
    inspect("asm", b"A" * (1 << 20) + b"A", "mov", fail=True)
    inspect("asm", b"\n" * 2_000_001, "mov", fail=True)
    inspect("fasta", b">a\nN\n" * 65 + b">empty", fail=True)
    seq = b">PRIVATE description\nN\nNN\n>next\nNN\n"
    assert inspect("fasta", seq, "PRIVATE") == dict(
        records=2, total_length=5, locations=[dict(record=1, line=1, end_line=3, length=3)], more=False)
    assert not inspect("fasta", seq, "private")["locations"]
    assert len(inspect("fasta", seq)["locations"]) == 2
    for bad in (b"NNN", b">a\n>b\nN", b">a\nN2", b">a"):
        inspect("fasta", bad, fail=True)
    for endian in "<>":
        vol = bytearray(360)
        struct.pack_into(endian+"i", vol, 0, 348)
        struct.pack_into(endian+"4h", vol, 40, 3, 1, 2, 2)
        struct.pack_into(endian+"2h", vol, 70, 4, 16)
        struct.pack_into(endian+"f", vol, 108, 352)
        vol[344:348] = b"n+1\0"
        struct.pack_into(endian+"4h", vol, 352, 7, 7, -6, 19)
        vol[348] = 1
        inspect("nifti", vol, fail=True)
        vol[348] = 0
        assert inspect("nifti", vol)["constant"]
        assert inspect("nifti", vol, "2") == dict(shape=[2, 1, 2], index=2, stored_min=-6, stored_max=19, constant=False)
    for index in ("0", "3"):
        inspect("nifti", vol, index, fail=True)
    inspect("nifti", vol[:-1], fail=True)
    vol[71] = 16
    inspect("nifti", vol, fail=True)
    for dtype, bits, level in [(2, 8, 255), (512, 16, 60000)]:
        struct.pack_into(">2h", vol, 70, dtype, bits)
        vol[352:] = level.to_bytes(bits // 8, "big") * 4
        assert inspect("nifti", vol) == dict(shape=[2, 1, 2], index=1, stored_min=level, stored_max=level, constant=True)
    inspect("dicom", b"PRIVATE", fail=True)

    for args in [(private,), ("inspect", "python", root/"PRIVATE"), ("book", private)]:
        call(*args, fail=True)
    call("events", "models", runtime=root/"PRIVATE", fail=True)
    assert "yamnet.onnx" in call("events", "models")
    trailing = subprocess.check_output([binary, "local", "events", "models", "--json"], cwd=root,
                                       env=dict(os.environ, LSS_MEDIA_PYTHON=sys.executable))
    assert "yamnet.onnx" in json.loads(trailing)
    assert call("inspect", "python", private)["result"]["issues"][0]["reason"] == "syntax"


def record_tools(root, binary):
    import io, zipfile
    def tree(data, *args, fail=False):
        p = subprocess.run([binary, "local", "tree", *args], input=data, cwd=root,
                           env=dict(os.environ, LSS_LOCAL_PYTHON=sys.executable),
                           capture_output=True, timeout=10)
        assert bool(p.returncode) == fail and not p.stderr and b"PRIVATE" not in p.stdout, p
        assert len(p.stdout) <= 32768
        obj = json.loads(p.stdout)
        if fail:
            assert list(obj) == ["error"]
        else:
            assert obj["sha256"] == hashlib.sha256(data).hexdigest() and obj["safety_notice"]
            return obj

    def gedzip(data, *extras):
        buf = io.BytesIO()
        with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as archive:
            archive.writestr("gedcom.ged", data)
            for name in extras:
                archive.writestr(name, "PRIVATE")
        return buf.getvalue()

    return tree, gedzip


def check_records(d, root, binary, private):
    tree, gedzip = record_tools(root, binary)
    ged = """0 HEAD
1 CHAR UTF-8
0 @I1@ INDI
1 NAME Zoë /Ávila/
1 BIRT
2 PLAC Vila
3 MAP
4 LATI N41.2
4 LONG W8.1
2 DATE ABT 1798
1 DEAT
2 PLAC Village
3 MAP
4 LATI S30
4 LONG E170
1 FAMS @F1@
1 NOTE dock
2 CONC yard
2 CONT On board
1 SOUR @S1@
0 @I2@ INDI
1 NAME Zoë /Avila/
1 FAMS @F2@
0 @F1@ FAM
1 WIFE @I1@
1 MARR
2 PLAC Village
3 MAP
4 LONG W01
2 DATE 1811
0 @S1@ SOUR
1 TITL Parish ledger
0 TRLR
"""
    raw = ged.encode()
    for data in (raw, ged.replace("UTF-8", "UNICODE").encode("utf-16"), gedzip(raw, "media/file.jpg")):
        first = tree(data, "zoe avila", "--limit", "1")
        assert first["matched"] == 2 and first["next"] == 4 and first["more"]
        assert first["hits"][0]["text"] == "Zoë /Ávila/" and first["hits"][0]["record"] == "@I1@"
        assert tree(data, "zoe", "--after", "4")["hits"][0]["record"] == "@I2@"
    assert tree(raw, "dockyard on")["hits"][0]["lines"] == [17, 19]
    assert not tree(raw, "ava")["hits"]
    indic = ged.replace("Zoë /Ávila/", "किरण").encode()
    assert tree(indic, "किरण")["matched"] == 1 and not tree(indic, "रण")["hits"]
    assert not tree(indic, "क")["hits"]
    tree(indic, "ि", fail=True)
    refs = tree(raw, "--record", "@I1@")["hits"]
    assert [h["target"] for h in refs if h.get("resolved")] == ["@F1@", "@S1@"]
    assert not tree(raw, "--record", "@I2@", "F2")["hits"][0]["resolved"]
    assert tree(raw, "--record", "@S1@", "ledger")["hits"][0]["path"] == "SOUR.TITL"
    geo = tree(raw, "--map")
    assert geo["unmapped"] == 1 and geo["matched"] == 2 and geo["type"] == "FeatureCollection"
    a, b = geo["features"]
    assert a["geometry"]["coordinates"] == [-8.1, 41.2] and b["geometry"]["coordinates"] == [170, -30]
    assert a["properties"]["date"] == "ABT 1798" and "date" not in b["properties"]
    assert a["properties"]["kind"] == "BIRT" and a["properties"]["line"] == 6
    assert tree(raw, "Village", "--map")["features"] == [b]
    conflict = raw.replace(b"4 LATI N41.2", b"4 LATI N41.2\n4 LATI N42")
    omitted = tree(conflict, "--map")
    assert geo["conflicts"] == 0 and omitted["unmapped"] == 2 and omitted["conflicts"] == 1
    variant = tree(raw.replace(b"Vila", b"Village"), "Village", "--map")
    assert len(variant["features"]) == 2 and variant["unmapped"] == 1
    assert tree(raw.replace(b"N41.2", b"N90.000000000000001"), "--map")["unmapped"] == 2
    assert tree(raw.replace(b" /", b"\xc2\xa0/"), "zoe avila")["matched"] == 2
    tree(raw, "/ \u0301", fail=True)
    coverage = raw.replace(b"0 TRLR", (b"1 DATA\n2 EVEN BIRT, DEAT\n3 DATE FROM 1701 TO 1800\n"
        b"3 PLAC Rivertown\n4 MAP\n5 LONG W8.2\n5 LATI N23\n2 EVEN MARR\n3 DATE 1899\n0 TRLR"))
    source, = tree(coverage, "--source-map")["features"]
    assert source["properties"] == dict(record="@S1@", name="Rivertown", line=36,
        kind="source", latitude_text="N23", longitude_text="W8.2", record_line=31, date="FROM 1701 TO 1800", event_types="BIRT, DEAT")
    assert tree(coverage, "--map")["features"] == [a, b]
    tree(coverage, "--source-map", "--map", fail=True)
    two = coverage.replace(b"0 TRLR", (b"3 PLAC Harbor\n4 MAP\n5 LATI N25\n5 LONG E1\n0 SOUR\n"
        b"1 DATA\n2 EVEN BURI\n3 PLAC Park\n4 MAP\n5 LATI N11\n5 LONG E2\n0 TRLR"))
    later = tree(two, "--source-map", "--limit", "1", "--after", "36")
    harbor, = later["features"]
    assert later["matched"] == 3 and later["next"] == 42
    assert harbor["properties"]["event_types"] == "MARR" and harbor["properties"]["date"] == "1899"
    park, = tree(two, "--source-map", "--after", str(later["next"]))["features"]
    assert park["properties"] == dict(record=None, name="Park", line=49,
        kind="source", latitude_text="N11", longitude_text="E2", record_line=46, event_types="BURI")
    doubled = tree(two.replace(b"5 LONG E2", b"5 LONG E2\n5 LONG W3"), "--source-map")
    assert doubled["unmapped"] == doubled["conflicts"] == 1 and doubled["features"] == [source, harbor]
    for bad in (raw[:-7], raw+b"0 TRLR\n", raw.replace(b"@I2@", b"@I1@"),
                raw.replace(b"1 TITL", b"4 TITL"), raw.replace(b"UTF-8", b"ANSEL"),
                raw.replace(b"ledger", b"PRIVATE\x00"), raw.replace(b"ledger", b"\xff"),
                gedzip(raw, "GEDCOM.GED"), gedzip(raw, "./gedcom.ged"), gedzip(raw)[:-1],
                gedzip(b"x"*(32*1024**2+1))):
        tree(bad, "avila", "--limit", "1", fail=True)
    disguised = bytearray(gedzip(b"x"*(32*1024**2+1)))
    for pos in (22, disguised.index(b"PK\x01\x02")+24):
        disguised[pos:pos+4] = len(raw).to_bytes(4, "little")
    tree(disguised, "avila", fail=True)
    tree(gedzip(raw, *map(str, range(4096))), "avila", fail=True)
    tree(gedzip(raw, *(str(i)+"x"*1024 for i in range(1000))), "avila", fail=True)
    tree(raw, fail=True)
    tree(raw, "--record", "PRIVATE", fail=True)
    for pos, bit in ((6, 1), (8, 8), (14, 1), (18, 1), (22, 1)):
        corrupt = bytearray(gedzip(raw))
        corrupt[pos] ^= bit
        tree(corrupt, "Zoë", fail=True)
    assert tree(raw.replace(b"Parish ", "Parish\u2009".encode()), "parish ledger")["matched"] == 1
    for event in (b"SOUR", b"_ARCHIVE", b"MARR"):
        assert tree(raw.replace(b"BIRT", event), "--map")["features"] == [b]
    precise = raw.replace(b"N41.2", b"N40.123456789012345").replace(b"W8.1", b"W75.123456789012345")
    point = tree(precise, "--map")["features"][0]
    assert point["properties"]["latitude_text"] == "N40.123456789012345"
    assert point["geometry"]["coordinates"] == [-75.123456789012345, 40.123456789012345]


def check_family_pages(d, root, binary, private):
    tree, _ = record_tools(root, binary)
    long = b'1 NOTE here '+b'"'*3745+b'\n2 CONC '+b'"'*3750+b'\n'
    block = b'0 HEAD\n0 @I1@ INDI\n'+long*3+b'0 TRLR\n'
    hit = tree(block, "here")
    assert hit["matched"] == 3 and hit["more"] and hit["next"] == 5
    assert tree(block, "here", "--after", "5")["hits"][0]["lines"] == [7, 8]
    tree(block.replace(b"here", b"here "), "here", fail=True)

    def readings(term, data, *args, fail=False):
        result = subprocess.run([binary, "local", "readings", term, *args],
                                env=dict(os.environ, LSS_LOCAL_PYTHON=sys.executable), cwd=root,
                                input=data, capture_output=True, timeout=10)
        assert bool(result.returncode) == fail and not result.stderr and b"PRIVATE" not in result.stdout
        assert len(result.stdout) <= 32768
        return json.loads(result.stdout)

    def pack(*items):
        return b"\n".join(json.dumps(o, indent=1).encode() for o in items)

    sample = dict(engine="local_vlm", mode="handwriting", sha256="a"*64, pages_processed=1,
                  elapsed_ms=4, injection_warnings=[], safety_notice="Untrusted", unverified=True,
                  model="reader", markdown="Café\nKamely 1907")
    other = dict(sample, markdown="Cafe\u0301\r\nKanely 1907", model="second")
    both = pack(sample, other)
    unclear = dict(sample, markdown="Lily[?]Kanely\nMarch [?] 1907\nLily Kanely")
    assert readings("Lily Kanely", pack(unclear))["hits"][0]["lines"] == [3,3]
    assert not readings("March 1907", pack(unclear),"--edits","1")["hits"]
    readings("Lily [?] Kanely", pack(unclear), fail=True)
    for x,y in [("Maß","Mast"), ("Mast","Maß"), ("一九八七","一九八六"),
                ("一九八六","一九八七"), ("一九八六年","一九八七年")]:
        assert not readings(x, pack(dict(sample, markdown=y)), "--edits", "1")["hits"]
    assert readings("café", pack(sample,dict(unclear, injection_warnings=["PRIVATE"])),
                    "--limit","1")["flagged_readings"] == [2]
    assert readings("一九八七",pack(dict(sample,markdown="一九八七")),"--edits","1")["exact"] == 1
    for x in ("İpek","i\u0307pek"):
        assert readings(x,pack(dict(sample,markdown="İpet")),"--edits","1")["variants"] == 1
    duplicate = pack(sample).replace(b'"model":',b'"model":"quiet","model":')
    readings("Café", duplicate, fail=True)
    readings("Café", pack(sample).replace(b'"elapsed_ms": 4', b'"elapsed_ms": NaN'), fail=True)
    for updates in ({"page":39}, {"source_sha256":"f"*64}, {"file":"PRIVATE.png"}):
        readings("Café",pack(sample,dict(other, **updates)), "--limit","1", fail=True)
    found = readings("CAFÉ Kanely", both, "--edits", "1", "--limit", "1")
    assert (found["exact"], found["variants"], found["omitted"], found["matched_readings"]) == (1, 1, 1, 2)
    hit, = found["hits"]
    assert hit["model"] == "second" and hit["lines"] == [1, 2] and hit["edits"] == 0
    assert readings("Kanely", pack(sample), "--edits", "1")["hits"][0]["observed"] == ["Kamely"]
    for query in ["1907 Café", "Kame", "Kamely 1908", "KameIy 1906"]:
        assert not readings(query, both, "--edits", "1")["hits"]
    for query, witness in [("Jon", "John"), ("John", "Jon"), ("John Holt", "Joan Hilt")]:
        assert not readings(query, pack(dict(sample, markdown=witness)), "--edits", "1")["hits"]
    page = dict(page=5, full_pixels=[50, 60], box_px=[0, 0, 50, 60], pixels=[50, 60], views=[])
    proof = dict(source_sha256="1"*64, box_1000=[0, 0, 1000, 1000],
                 pages=[page], outputs={"page-5.png": "a"*64})
    for key, (name, y, h) in zip("bcde", [("top", 0, 20), ("upper", 0, 36),
                                           ("lower", 24, 36), ("bottom", 40, 20)]):
        path = f"page-5-{name}.png"
        page["views"].append(dict(file=path, clockwise=0, box_px=[0, y, 50, y+h], pixels=[50, h]))
        proof["outputs"][path] = key*64
    crop = dict(other, sha256="e"*64)
    hit, = readings("Kanely", pack(proof, sample, crop))["hits"]
    assert hit["page"] == 5 and hit["file"] == "page-5-bottom.png" and hit["box_px"] == [0,40,50,60]
    for bad in [pack(sample, crop), both+b" PRIVATE", both+b' {"a":1,"a":2}', both+b' {"a":NaN}',
                pack(sample, dict(other, markdown="PRIVATE\u202e")), pack(sample, dict(other, pages_processed=True)),
                pack(proof, dict(crop, sha256="f"*64)), pack(*[sample]*33), pack(dict(sample, markdown="a "*100001))]:
        readings("Café", bad, "--limit", "1", fail=True)
    many = readings("É"*200, pack(dict(sample, markdown=("é"*200+" ")*100)), "--limit", "50")
    assert many["exact"] == 100 == many["omitted"]+len(many["hits"]) and many["omitted"] > 50
    unreadable = readings("Café", pack(dict(sample, markdown="[?]"), sample))
    assert unreadable["readings"] == 2 and unreadable["matched_readings"] == 1
    assert "box_px" not in found["hits"][0] and "page" not in found["hits"][0]
    assert found["hits"][0]["reading"] == 2
    same = readings("Café", pack(sample, sample))
    assert [h["reading"] for h in same["hits"]] == [1, 2]
    # A spread 101 pixels wide overlaps at x=49..51. Check both rotations.
    spread = dict(page, pixels=[101,60], full_pixels=[101,60], box_px=[0,0,101,60], views=[])
    layout = dict(proof,pages=[spread],outputs={"page-5.png":"a"*64})
    for side, x in (("left",0), ("right",49)):
        for suffix, angle in (("",0), ("-cw",90), ("-ccw",270)):
            name = "page-5-"+side+suffix+".png"
            layout["outputs"][name] = str(len(layout["outputs"]))*64
            spread["views"].append(dict(file=name,clockwise=angle,box_px=[x,0,x+52,60],
                                        pixels=[60,52] if angle else [52,60]))
    halves = pack(layout,dict(sample,sha256="2"*64),dict(other,sha256="6"*64))
    hits = readings("Café", halves)["hits"]
    assert [(h["box_px"],h["clockwise"]) for h in hits] == [([0,0,52,60],90),([49,0,101,60],270)]
    spread["views"][5]["pixels"] = [52,60]
    readings("Café", pack(layout,sample), fail=True)
    fixture = dict(file="page-5-repaired.png", pixels=[60, 50], clockwise=90, correction_ccw=0.0,
                   deskewed=False, source_from_repaired=[[0.0, 1, 0], [-1, 0, 59.0]])
    base = {k:v for k,v in page.items() if k != "views"}
    repaired = dict(proof, pages=[dict(base, repair=fixture)],
                    outputs={"page-5.png": "a"*64, "page-5-repaired.png": "e"*64})
    hit, = readings("Kanely", pack(repaired, sample, crop))["hits"]
    assert hit["clockwise"] == 90 and hit["box_px"] == [0, 0, 50, 60] and hit["correction_ccw"] == 0
    # Inverse from OpenCV for a 90 degree turn and a 10 degree deskew.
    inverse = [[.17364817767,.98480775301,-10.369042666],[-.98480775301,.17364817767,57.368438485]]
    tilted = dict(fixture,pixels=[68,60],deskewed=True,correction_ccw=10.,source_from_repaired=inverse)
    adjusted = dict(repaired,pages=[dict(base,repair=tilted)])
    hit, = readings("Kanely",pack(adjusted,crop))["hits"]
    assert hit["correction_ccw"] == 10 and hit["box_px"] == [0,0,50,60]
    inverse[0][2] += .01
    readings("Kanely",pack(adjusted,crop),fail=True)
    for bad in (dict(repaired, **sample), dict(repaired, lang="eng+"), dict(repaired, notice=False),
                dict(repaired, pages=[dict(base, repair=fixture, sha256="e"*64)])):
        readings("Café", pack(bad, sample), fail=True)
    negative = dict(repaired, pages=[dict(base, repair=dict(fixture, negative=True))])
    inverted = readings("Kanely", pack(negative, sample, crop), "--edits", "1")["hits"]
    assert inverted[0]["negative"] is True and "negative" not in inverted[1]
    for update in (dict(negative=1), dict(sha256="e"*64), dict(file="other"), dict(pixels=[50,60]), dict(correction_ccw=1),
                   dict(deskewed=True), dict(clockwise=True), dict(source_from_repaired=[[0,1,0],[-1,0,60]]),
                   dict(source_from_repaired=[[0,1,0],[-1,0,float("inf")]])):
        bad = dict(repaired, pages=[dict(base, repair=dict(fixture, **update))])
        readings("Café", pack(bad, sample, crop), fail=True)
    readings("Café", pack(repaired, dict(sample, sha256="f"*64)), fail=True)
    readings("Café", pack(dict(repaired,outputs=dict.fromkeys(repaired["outputs"], "a"*64)),sample),fail=True)
    readings("Café", pack(repaired, sample)+b' {"x":1e999}', fail=True)
    assert readings("a"*256, pack(dict(sample,markdown="a"*256)))["exact"] == 1
    assert readings("x "*16, pack(dict(sample,markdown="x "*16)))["exact"] == 1
    readings("x "*17, both, fail=True)
    page["views"][-1]["box_px"][1] += 1
    readings("Café", pack(proof, sample, crop), fail=True)
    readings("a"*257, both, fail=True)

    def genealogy(request, records, fail=False, mode=()):
        data = request if isinstance(request, bytes) else json.dumps(request).encode()
        p = subprocess.run([binary, "local", "genealogy", *mode],
                           input=data+b"\n"+records.encode(), env=dict(os.environ, LSS_LOCAL_PYTHON=sys.executable),
                           cwd=root, capture_output=True, timeout=10)
        assert bool(p.returncode) == fail and not p.stderr and b"PRIVATE" not in p.stdout, p
        assert len(p.stdout) <= 16384
        result = json.loads(p.stdout)
        if fail:
            assert set(result) == {"error"}
        return result

    header = "year,place,subject,source,house,street,district,role,employer,witness,lines,other\n"
    records = (header+
        "1920,Ville,Éva,register,407,Oak,8,head,Works,Léon,65,PRIVATE\n"
        "1920,Ville,Four,census,407,oak,8,boarder,,,71-74,\n"
        "1920,Ville,Fifth,census,411,Oak,8,neighbor,,,75,\n"
        "1920,Ville,Sixth,census,407,Oak,9,head,works,,83,\n"
        "1920,Ville,Seventh,church,,,,guest,,LÉON,1,\n"
        "1920,Elsewhere,Eighth,local,407,Oak,8,head,Works,Léon,1,\n"
        "1921,Ville,Ninth,other,407,Oak,8,head,,,1,\n"
        "1920,Ville,Ева,census,, ,8,alias,,,85,\n")
    q = {"name":"E\u0301va"}
    report = genealogy(q, records)
    assert [r["row"] for r in report["matches"]] == [1]
    assert [(r["row"], r["links"][0]["via"]) for r in report["leads"]] == [
        (2, ["address"]), (4, ["employer"]), (5, ["witness"])]
    assert report["leads"][0]["lines"] == "71-74" and report["leads"][0]["links"][0]["seed"] == 1
    assert report["leads"][1]["links"][0]["district_conflict"] and not report["more"]
    both = genealogy(q, records + "1920,Ville,Éva,index,407,Oak,8,head,,,65,\n")
    assert both["multiple_seeds"] and [link["seed"] for link in both["leads"][0]["links"]] == [1, 9]
    assert sum(r["row"] == 2 for r in both["leads"]) == 1
    genealogy(q, records + records.splitlines()[1] + "\n", fail=True)
    assert genealogy(dict(q, aliases=["Ева"]), records)["matches"][1]["match"] == "alias"
    assert len(genealogy(dict(q, window=1), records)["leads"]) == 4
    assert not genealogy(dict(q, year=1921), records)["matches"]
    assert not genealogy(dict(q, place="Elsewhere"), records)["matches"]
    other = "subject,year,place,source,street,house\n"
    assert not genealogy(dict(q, year=1900, window=5),
        other+"Éva,1895,A,X,Oak,1\nBob,1905,A,Y,Oak,1\n")["leads"]
    assert not genealogy(q, other+"Éva,1920,A,X,Oak,\nBob,1920,A,X,Oak, \n")["leads"]
    assert not genealogy(q, other+"Éva,1920,Unknown,X,Oak,1\nBob,1920,unknown,Y,Oak,1\n")["leads"]
    assert not genealogy({"name":"unknown"}, other+"Unknown,1920,A,X,Oak,1\n")["matches"]
    for name, code in [("Smith","S-530"), ("Ashcraft","A-261"), ("Pfister","P-236"),
                       ("Tymczak","T-522"), ("Lee","L-000"), ("Washington","W-252")]:
        r = genealogy({"name":name,"soundex":True},other+"Smyth,1920,A,X,Oak,1\nBob,1920,A,X,Oak,1\n")
        assert r["soundex"] == code and not r["leads"]
        if name == "Smith":
            assert r["matches"][0]["match"] == "phonetic"
    for request, csv_data in [(q, records+"PRIVATE\n"), (q, other+"X,0,A,x,B,1\n"),
                              (b'{"name":"A","name":"B"}', records), (b'x'*4096, records),
                              (dict(q, window=True), records), (dict(q, aliases=["abc"]*9), records),
                              (q, header.replace("other","YEAR")+records), (q, "X"*8388609)]:
        genealogy(request, csv_data, fail=True)
    scans = "year,place,subject,source,scan\n1920,Town,Éva,Book,card A\n1920,Town,Éva,Book,card B\n"
    assert [m["scan"] for m in genealogy(q, scans)["matches"]] == ["card A", "card B"]
    assert not genealogy({"name":"none","soundex":True}, other+"Nunn,1920,A,X,Oak,1\n")["matches"]
    genealogy(q, scans + '1920,Town,Bob,bad"source,PRIVATE\n', fail=True)
    quoted = genealogy(q, scans + '1920,Town,Éva,"Book, ""North""",card C\n')
    assert quoted["matches"][-1]["source"] == 'Book, "North"'
    genealogy(q, scans.replace("scan", "\u0301"*1000+"\u0323"*1000), fail=True)
    request = b'{"name":"Test"}'.ljust(4095)
    genealogy(request, scans)
    genealogy(request+b" ", scans, fail=True)
    with subprocess.Popen([binary, "local", "genealogy"], cwd=root, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          env=dict(os.environ, LSS_LOCAL_PYTHON=sys.executable)) as child:
        child.stdin.write(request+b" ")
        child.stdin.flush()
        try:
            assert child.wait(timeout=5) != 0
            assert set(json.loads(child.stdout.read())) == {"error"} and not child.stderr.read()
        finally:
            if child.poll() is None:
                child.kill()
    full = "year,place,subject,source,extra\n" + "".join(
        f"1920,A,Test,{i}," + "x"*65000+"\n" for i in range(129)) + "1920,A,Test,last,"
    full = full.ljust(8388608,"x")
    assert genealogy(request, full)["more"]
    genealogy(request, full+"x", fail=True)
    household = ("subject,year,place,source,house,street,witness\nÉva,1920,A,X,1,Oak,\n"
                 + "".join(f"B{i},1920,A,page{i},1,Oak,Other\n" for i in range(4))
                 + "Separate,1920,A,Y,2,Oak,Other\n")
    assert [r["row"] for r in genealogy(q, household)["leads"]] == [2,3,4,5]
    dense = other+"".join(f"Éva,1920,A,book{i},Oak,1\n" for i in range(20000))
    assert genealogy(q, dense)["more"]
    genealogy(q, dense+"Bob,1920,A,X,Oak,1\n", fail=True)

    common = other + "Éva,1920,A,X,Oak,1\n" + "".join(f"B,1920,A,{i},Oak,1\n" for i in range(16))
    assert len(genealogy(q, common)["leads"]) == 16 and not genealogy(q, common)["more"]
    assert genealogy(q, common+"B,1920,A,16,Oak,1\n")["more"]
    aliases = other + "".join(f"Éva,1920,A,{i},Oak,1\n" for i in range(8))
    assert len(genealogy(q, aliases)["matches"]) == 8 and not genealogy(q, aliases)["more"]
    assert genealogy(q, aliases+"Éva,1920,A,8,Oak,1\n")["more"]
    big = other + "".join(f"Éva,1920,A,{i},{'字'*160},{'字'*160}\n" for i in range(8))
    assert genealogy(q, big)["more"]
    def pages(query, rows):
        page = genealogy(query, rows)
        seen = set()
        yield page
        while page["more"]:
            assert page["next"] not in seen and len(seen) < 40
            seen.add(page["next"])
            page = genealogy(dict(query, cursor=page["next"]), rows)
            yield page
        assert "next" not in page

    persons = other+"".join(f"Éva,1920,A,source{i},Oak,{i}\n" for i in range(1, 15))
    namesakes = persons+"Two,1920,A,book1,Oak,2\nFourteen,1920,A,book2,Oak,14\n"
    a, b = pages(q, namesakes)
    assert [r["row"] for r in a["matches"]+b["matches"]] == list(range(1, 15))
    assert [p["leads"][0]["links"][0]["seed"] for p in (a,b)] == [2,14]
    f = genealogy(dict(q, focus=14), namesakes)
    assert f["multiple_seeds"] and f["counts"]["exact"] == 14 and len(f["matches"]) == 1
    assert f["leads"] == b["leads"] and not f["more"]
    prefix = json.dumps(a["next"]).encode()+b"\n"+json.dumps(q).encode().ljust(4095)
    assert genealogy(prefix, namesakes) == b
    for focus in [0, 15, True, None, "1", 20001]:
        genealogy(dict(q, focus=focus), namesakes, fail=True)
    changed = dict(q, cursor=a["next"])
    genealogy(changed, namesakes.replace("book2", "book3"), fail=True)
    genealogy(dict(changed, year=1910), namesakes, fail=True)
    alternate = dict(q, aliases=["Unused"])
    assert genealogy(alternate, namesakes)["matches"] == a["matches"]
    genealogy(dict(alternate, cursor=a["next"]), namesakes, fail=True)
    genealogy(dict(changed, cursor="9"+a["next"][1:]), namesakes, fail=True)
    genealogy(dict(changed, cursor=None), namesakes, fail=True)
    genealogy(q, namesakes+"bad,PRIVATE\n", fail=True)
    for x in [[], ["Év?"], [" *ler"], ["Smi.*"], ["a[bc]?"], ["John**"], ["Foo*?x"],
              ["Sm?t?e?"], ["Sm?th"]*9, ["a"*120+"?"], [2], None, ["Smith"]]:
        genealogy(dict(q, patterns=x), namesakes, fail=True)
    variants = other+"".join(f"{n},1920,A,p{i},Elm,1\n" for i,n in enumerate(
        ["Smith","Smyth","Smithe","Smiðh","Sm1th","Sm²th","Éleve","Smithson","Unknown","Smy th"]))
    typed = dict(name="Smith", aliases=["Smithe"], soundex=True, patterns=["Sm?th", "Smi?h", "Él*ve", "unk*wn"])
    result = genealogy(typed, variants)
    assert [(r["row"],r["match"]) for r in result["matches"]][:5] == [
        (1,"exact"), (3,"alias"), (2,"spelling"), (4,"spelling"), (7,"spelling")]
    assert result["counts"]["spelling"] == 3
    assert not genealogy(dict(typed, focus=4), variants)["leads"]
    assert not genealogy(dict(name="Zed",patterns=["abc*x"]), other+"abc123x,1920,A,p,Oak,1\n")["matches"]
    for pattern, value, expected in [("Stra?e","Straße",True), ("Strass?","Straße",True),
            ("İst*","İstanbul",True), ("İst*","i\u0307stanbul",True),
            ("i\u0307st*","İstanbul",True), ("?stan*","i\u0307stanbul",True),
            ("राजधा*","राजधानी",True), ("राजध*","राजधानी",False), ("a?bcd","a\u0345bcd",False),
            ("A?bc","a\u0345bc",False), ("Gro?e","Grosse",False),
            ("f?é*e","Free\u0301e",False), ("A?b*c","azbdc",True), ("Stra*e","Stra123e",False),
            ("abc*x","abcabcdefghx", True), ("abc*x","abcabcdefghix",False)]:
        response = genealogy({"name":"Zed","patterns":[pattern]}, other+f"{value},1920,A,X,Elm,1\n")
        assert bool(response["matches"]) == expected, pattern
    genealogy(dict(q,patterns=["ﬃ*"]), namesakes, fail=True)
    genealogy(dict(q,patterns=["ßa*"]), namesakes, fail=True)
    crowded = other+"".join(f"Éva,1920,A,{i},Oak,1\n" for i in range(10))
    crowded += "".join(f"R{i},1920,A,doc{i},Oak,1\n" for i in range(40))
    links = [(r["row"],l["seed"]) for page in pages(q,crowded) for r in page["leads"] for l in r["links"]]
    assert sorted(links) == [(i,j) for i in range(11,51) for j in range(1,11)]
    # Force the byte limit to split each support group before the count limit.
    long_field = ('字\\' + '""') * 50
    wide = other.rstrip()+",image,role\n"
    wide += "".join(f"Éva,1920,A,{i},Oak,1,,\n" for i in range(10))
    wide += "".join(f'R{i},1920,A,"{long_field}{i}",Oak,1,{"字"*150},{"字"*150}\n' for i in range(40))
    expected = list(range(11,51))
    pending = []
    groups = []
    for page in pages(q, wide):
        seeds = [r["row"] for r in page["matches"]]
        if not pending:
            groups.append(seeds)
            pending = expected.copy()
        assert seeds == groups[-1] and 0 < len(page["leads"]) < 16
        for lead in page["leads"]:
            assert lead["row"] == pending.pop(0)
            assert [link["seed"] for link in lead["links"]] == seeds
    assert not pending and groups == [list(range(1,9)), [9,10]]
    assert [r["row"] for page in pages(q,big) for r in page["matches"]] == list(range(1,9))
    assert genealogy(dict(q,focus=20000),dense)["matches"][0]["row"] == 20000


def check_places(d, root, binary, private):
    tree, gedzip = record_tools(root, binary)
    def places(op, data, db, fail=False):
        p = subprocess.run([binary, "local", "places", op, db], input=data, cwd=root,
                           env=dict(os.environ, LSS_LOCAL_PYTHON=sys.executable),
                           capture_output=True, timeout=10)
        assert bool(p.returncode) == fail and not p.stderr and b"PRIVATE" not in p.stdout, p
        if fail:
            assert set(json.loads(p.stdout)) == {"error"} and b"HIDENAME" not in p.stdout and b"Inland" not in p.stdout
        return json.loads(p.stdout)

    folder = root/"points"
    folder.mkdir(mode=0o700)
    def index(op, data, count=1):
        db = folder/(op+".db")
        assert places("index-"+op,data,db) == {"indexed":count}
        assert db.stat().st_mode & 0o077 == 0
        places("index-"+op, data, db, fail=True)
        req = {"latitude":10,"longitude":179.99,"radius_km":3,"query":"cafe"}
        hit, = places("find", json.dumps(req).encode(), db)["hits"]
        assert (hit["name"],hit["latitude"],hit["longitude"]) == ("Café & Pier",10,-179.99)
        return hit

    def invalid(op, *sources):
        for data in sources:
            target = folder/"PRIVATE.db"
            assert set(places("index-"+op, data, target, fail=True)) == {"error"}
            assert not target.exists()

    geo = {"type":"FeatureCollection","features":[{"type":"Feature","geometry":{
        "type":"Point","coordinates":[-179.99,10,17]},"properties":{
        "name":"Café & Pier","region":"West","kind":"BIRT","record":"@I1@","line":24}}],
        "matched":1,"after":0,"more":False}
    raw = json.dumps(geo).encode()
    for label in (b"NAME", b"title"):
        assert places("index-geojson",raw.replace(b'"name"',b'"'+label+b'"'), root/label.decode()) == {"indexed":1}
    f, = geo["features"]
    def pair(last):
        return json.dumps(dict(geo, features=[dict(f, properties={"name":"First"}), last], matched=2)).encode()
    hit = index("geojson",pair(f),2)
    assert hit["line"] == 2 and hit["region"] == "West" and hit["kind"] == "BIRT"
    invalid("geojson", raw + b" PRIVATE", raw.replace(b'"type":', b'"type":1, "type":',1),
            raw.replace(b"Point",b"Polygon"), raw.replace(b"-179.99", b"-180.00000000000000001"),
            raw.replace(b"-179.99",b"-0.00000000000000000000000000000000000000000000000000001e-990"),
            raw.replace(b"-179.99",b"true"), raw.replace(b"17]",b"17, 18]"),
            raw.replace(b"17]",b"NaN]"), raw.replace(b", 10, 17",b""),
            raw.replace(b", 10,",b", 91,"), raw.replace(b", 10,",b", -179.99,"),
            raw.replace(b"Caf",b"A"*257), raw[:-1]+b',"crs":{}}', raw.ljust(16*1024**2+1),
            pair(dict(f, geometry=dict(f["geometry"], geometries=[{"type":"LineString","coordinates":[[0,0],[3,4]]}]))),
            pair(dict(f, coordinates=[1,2])), pair(dict(f, features=[])),
            *(json.dumps(dict(geo, **change)).encode() for change in (
                {"geometry":None},{"next":2},{"after":1},{"more":True},{"matched":2},{"more":0},
                {"features":geo["features"]+[{}],"matched":2})))
    gpx = ('<gpx xmlns="http://www.topografix.com/GPX/1/1"><wpt lat="10" lon="-179.99">'
           '<extensions><name>PRIVATE</name></extensions><name>Café &amp; Pier</name>'
           '<type>Stop</type></wpt><trk><name>PRIVATE</name></trk></gpx>').encode()
    waypoint = b'<wpt lat="11" lon="-179.99"><name>First</name></wpt>'
    hit = index("gpx",gpx.replace(b"<wpt ",waypoint+b"<wpt "),2)
    assert hit["kind"] == "Stop" and hit["line"] == 2
    kml = ('<kml xmlns="http://www.opengis.net/kml/2.2"><Document><Folder><Placemark>'
           '<ExtendedData><name>PRIVATE</name></ExtendedData><Point><coordinates>-179.99,10,22'
           '</coordinates></Point><name>Café &amp; Pier</name></Placemark></Folder></Document></kml>').encode()
    first = b"<Placemark><name>First</name><Point><coordinates>1,1</coordinates></Point></Placemark>"
    second = kml.replace(b"<Placemark>",first+b"<Placemark>")
    assert index("kml",second,2)["line"] == 2
    invalid("kml", second.replace(b"</Point><name>",b"</Point><MultiPoint/><name>"),
            second.replace(b"</Point><name>",b"<LineString/></Point><name>"),
            second.replace(b"</Point><name>",b'<extrude><Point/></extrude></Point><name>'),
            second.replace(b"</Point><name>",b'</Point><x:Point xmlns:x="foreign"/><name>'))
    for op, xml in [("kml",kml), ("gpx",gpx)]:
        invalid(op, xml[:-1], xml+b"PRIVATE", xml.replace(b"www.",b"other."),
                xml.replace(b"<name>Caf",b"<name>two</name><name>Caf"),
                xml.replace(b"<name>Caf",b"<name><x/>Caf"), xml.replace(b"-179.99",b"181"),
                b'<!DOCTYPE x [<!ENTITY ext SYSTEM "file:///PRIVATE">]>'+xml,
                b'<?xml version="1.0" encoding="ISO-8859-1"?>'+xml)
    invalid("kml", kml.replace(b"</Point>",b"</Point><Point/>"),
            kml.replace(b"</Point>",b"</Point><LineString/>"), kml.replace(b"10,22", b"10 0,22"),
            kml.replace(b"10,22",b"10,PRIVATE"), kml.replace(b"<Folder>",b"<Folder>"*66))
    invalid("gpx", gpx.replace(b"<wpt",b"<rtept").replace(b"</wpt",b"</rtept"),
            gpx.replace(b'lat="10"',b'lat="10.000000000000000001"'))
    assert len(list(folder.iterdir())) == 3

    # The last family points are beyond the single-page map limit.
    home = ("0 HEAD\n0 @I1@ INDI\n1 NAME HIDENAME\n" +
            "1 RESI\n2 PLAC Inland\n3 MAP\n4 LATI N52\n4 LONG E6\n"*51 +
            "1 CENS\n2 PLAC No map\n1 RESI\n2 PLAC Conflict\n3 MAP\n4 LATI S9\n4 LATI N9\n4 LONG W10\n"
            "0 @F1@ FAM\n1 MARR\n2 DATE 1794\n2 PLAC Café Pier\n3 MAP\n4 LATI N10\n4 LONG W179.99\n"
            "1 EVEN\n2 PLAC Café Pier\n3 MAP\n4 LATI N10\n4 LONG W179.99\n"
            "1 DIV\n2 PLAC 𝐁ank\n3 MAP\n4 LATI N10.0000001\n4 LONG W179.99\n"
            "0 @S1@ SOUR\n1 DATA\n2 EVEN MARR\n3 DATE FROM 1771 TO 1822\n3 PLAC Parish\n4 MAP\n"
            "5 LATI N10\n5 LONG W179.99\n0 TRLR\n")
    blob = home.encode()
    lines = [n for n, line in enumerate(home.splitlines(), 1) if line.endswith("Café Pier")]
    assert tree(blob, "--map", "--limit", "50")["more"]
    assert tree(blob, "--map", "bank")["features"][0]["properties"]["name"] == "𝐁ank"
    assert tree(blob, "--map", "𝐈nland")["matched"] == 51
    coastal = b'{"latitude":10,"longitude":179.99,"radius_km":3}'
    exact = b'{"latitude":10,"longitude":-179.99,"radius_km":0}'
    for n, data in enumerate([blob, home.encode("utf-16"), gedzip(blob, "media/never-open")]):
        db = folder/f"events-{n}"
        report = places("index-tree", data, db)
        assert report == dict(indexed=54, unmapped=2, conflicts=1, layer="events",
                              sha256=hashlib.sha256(data).hexdigest())
        assert db.stat().st_mode & 0o777 == 0o600 and b"HIDENAME" not in db.read_bytes()
        places("index-registers", data, db, fail=True)
        hits = places("find", exact, db)["hits"]
        assert [(h["line"], h["kind"]) for h in hits] == list(zip(lines, ["MARR","EVEN"]))
        assert all(h["name"] == "Café Pier" and h["region"] == "" for h in hits)
        assert len(places("find", coastal, db)["hits"]) == 3
        bank, = places("find", exact.replace(b":10,", b":10.0000001,"), db)["hits"]
        assert bank["name"] == "𝐁ank"
        nearby, = places("find", coastal[:-1]+b',"query":"bank"}', db)["hits"]
        assert nearby["line"] == bank["line"] and nearby["name"] == bank["name"]
        places("find", exact.replace(b":10,", b":10.0000000000000001,"), db, fail=True)
        page = tree(data, "--map", "--after", str(hits[0]["line"]-1), "--limit", "1")
        prop = page["features"][0]["properties"]
        assert page["sha256"] == report["sha256"] and prop["line"] == lines[0]
        assert prop["record"] == "@F1@" and prop["date"] == "1794"
    registers = folder/"registers"
    assert places("index-registers",blob,registers) == dict(indexed=1, unmapped=0, conflicts=0,
        layer="registers", sha256=hashlib.sha256(blob).hexdigest())
    source, = places("find", coastal, registers)["hits"]
    assert source["name"] == "Parish" and source["kind"] == "source"
    event = tree(blob, "--source-map", "--after", str(source["line"]-1))["features"][0]["properties"]
    assert event["record"] == "@S1@" and event["date"] == "FROM 1771 TO 1822"
    invalid("tree", blob[:-5], blob.replace(b"@S1@",b"@I1@"), blob.replace(b"Inland",b" Coast"),
            blob.replace(b"N52",b"N51.000000000000001"), blob.replace(b"Inland",b"X"*256),
            b"0 HEAD\n0 TRLR\n")
    invalid("registers", blob[:-5], blob.replace(b"5 LATI N10",b"5 LATI N91"))
    assert len(list(folder.iterdir())) == 7


def check_collection(d, root, binary, private):
    def collect(name, raw, *args, fail=False, local=False, stdin=None):
        cmd = ["local", "dataset"] if local else ["collect"]
        run = subprocess.run([binary, "--config", private, *cmd, name, "--source", "study", *args],
                             input=raw, stdin=stdin, env=dict(os.environ, PYTHONPATH=d, LSS_LOCAL_PYTHON=sys.executable),
                             cwd=root, capture_output=True, timeout=10)
        assert bool(run.returncode) == fail and not run.stderr and b"PRIVATE" not in run.stdout, run
        receipt = json.loads(run.stdout)
        if fail:
            assert receipt["error"] and not list(root.rglob(".collect-*"))
            return
        content = (root / name).read_bytes()
        assert (root / name).stat().st_mode & 0o777 == 0o600
        assert receipt["input_sha256"] == hashlib.sha256(raw).hexdigest()
        assert receipt["output_sha256"] == hashlib.sha256(content).hexdigest()
        return receipt, list(map(json.loads, content.splitlines()))

    raw = json.dumps({"hits": [{"a/b": [{"~": 42}], "extra": i} for i in range(2)],
                      "diagnostics": [{"ok": False, "error": "PRIVATE"}]}, indent=2).encode()
    opts = ("--rows", "/hits", "--field", "id=/a~1b/0/~0", "--dedupe", "--expect", "2")
    receipt, rows = collect("study", raw, *opts)
    assert receipt["partial"] and receipt["duplicates_removed"] == 1 and receipt["written"] == 1
    assert rows[0]["data"] == {"id": 42} and rows[0]["source"] == "study" and rows[0]["license_claim"] is None
    assert rows[0]["untrusted_source"] and rows[0]["sha256"] == hashlib.sha256(b'{"id":42}').hexdigest()
    assert collect("copy", raw, *opts, local=True) == (receipt, rows)
    csv = 'id,title\r\n001,"café, 東京\r\nline two"\r\n'.encode()
    _, rows = collect("csv", csv, "--format", "csv", "--license", "CC0-1.0")
    assert rows[0]["data"] == {"id": "001", "title": "café, 東京\r\nline two"}
    assert rows[0]["license_claim"] == "CC0-1.0"
    pair = b'{"id":7,"x":null}\n{"x":null,"id":7}\n'
    _, rows = collect("events", pair, "--format", "jsonl")
    assert [r["record"] for r in rows] == [1, 2] and rows[0]["sha256"] == rows[1]["sha256"]
    docs = b'{"coverage":{"crawls":[{"outcome":"empty"}]},"items":[{"id":7}]}' + b"\n"
    receipt, rows = collect("shards", docs * 2, "--rows", "/items", "--format", "jsonl", "--expect", "2")
    assert receipt["partial"] and [r["record"] for r in rows] == [1, 2]
    _, rows = collect("tsv", b"id\tid2\n1\t02", "--format", "tsv")
    assert rows[0]["data"] == {"id": "1", "id2": "02"}
    for bad, flags in [(b"[]", ()), (b'{"id":1,"id":2}', ()), (b'{"n":NaN}', ()),
                       (b'{"n":0.1234567890123456789}', ()), (b'{}', ("--PRIVATE",)),
                       (b'{"x":"' + b"a"*2097152 + b'"}', ("--field", "a=/x", "--field", "b=/x")),
                       (pair+b"PRIVATE", ("--format", "jsonl")), (raw, ("--expect", "2")),
                       (raw, ("--rows", "/missing")), (b"a,a\n1,2", ("--format", "csv")),
                       (pair, ("--format", "jsonl", "--field", "x=/bad")),
                       (b'{"s":"'+b"x"*1048576+b'"}', ("--format", "jsonl"))]:
        collect("PRIVATE", bad, *flags, fail=True)
        assert not (root / "PRIVATE").exists()
    for fmt, sep in (("csv", b","), ("tsv", b"\t")):
        header = sep.join([b"id", b"title", b"tag"]) + b"\n"
        malformed = header + sep.join([b"1", b'ab"c', b'd"']) + b"\n"
        collect("PRIVATE", malformed, "--format", fmt, fail=True)
        assert not (root / "PRIVATE").exists()
        valid = header + sep.join([b"1", b'"ab""c\nd"', b"ok"]) + b"\n"
        assert collect(fmt+"-quotes", valid, "--format", fmt)[1][0]["data"]["title"] == 'ab"c\nd'
    for ok in (True, False):
        doc = json.dumps({"diagnostics": [{"ok": ok}], "hits": []}).encode()
        for i, data in enumerate((doc, b"["+doc+b"]", doc+b"\n")):
            fmt = "jsonl" if i == 2 else "json"
            assert collect(f"status-{ok}-{i}", data, "--format", fmt)[0]["partial"] is not ok
    folder = root/"permissions"
    folder.mkdir()
    folder.chmod(0o755)
    collect("permissions/rows", raw, fail=True)
    assert not list(folder.iterdir())
    folder.chmod(0o700)
    collect("permissions/rows", raw)
    read_fd, write_fd = os.pipe()
    with os.fdopen(read_fd, "rb") as pipe, os.fdopen(write_fd, "wb", buffering=0) as writer:
        os.set_blocking(read_fd, False)
        writer.write(b'{"id":1}\n')
        collect("prefix", None, "--format", "jsonl", fail=True, stdin=pipe)
        writer.write(b'{"id":2}\n')
        assert not (root / "prefix").exists()
    (root / "link").symlink_to(root / "absent")
    collect("link", raw, fail=True)
    collect("study", raw, fail=True)
    assert not (root / "absent").exists() and (root/"study").read_bytes() == (root/"copy").read_bytes()

    check_link_inventory(collect, root, binary)


def check_link_inventory(collect, root, binary):
    link = "https://Example.org/manual/v1"
    other = "https://[::1]:8080/a"
    raw = json.dumps([{"a/~": [link, other]}, link, link.lower(), {"partial": True}]).encode()
    result, rows = collect("inventory", raw, "--links")
    assert (result["read"], result["written"], result["duplicates_removed"], result["skipped"]) == (4, 3, 1, 0)
    assert result["partial"] and [r["data"]["url"] for r in rows] == [link, other, link.lower()]
    assert rows[0]["data"] == dict(url=link, host="example.org", count=2,
                                   occurrences=[{"pointer": "/0/a~1~0/0"}, {"pointer": "/1"}])
    assert rows[1]["data"]["host"] == "::1"
    for row in rows:
        blob = json.dumps(row["data"], sort_keys=True, separators=(",", ":")).encode()
        assert row["untrusted_source"] and row["sha256"] == hashlib.sha256(blob).hexdigest()

    bom = ("\ufeff"+link+"\n"+other+"\n").encode()
    status, kept = collect("bom", bom, "--links", "--format", "text")
    assert status["partial"] and status["skipped"] == 1
    assert [r["data"]["url"] for r in kept] == [other]
    host = ("a"*63+".")*3 + "b"*61
    urls = ["https://"+host+suffix for suffix in ("", ".", "b", "b.")]
    status, kept = collect("hosts", json.dumps(urls).encode(), "--links")
    assert status["skipped"] == 2 and [r["data"]["url"] for r in kept] == urls[:2]
    keys = {k: link for k in ("?", "a\\b\t", "\u200b", "?"+"x"*4096)}
    status, kept = collect("private-keys", json.dumps([keys, link]).encode(), "--links")
    assert status["skipped"] == 4 and kept[0]["data"]["occurrences"] == [{"pointer": "/1"}]

    opts = ("--links", "--format", "jsonl")
    one = json.dumps(link).encode() + b"\n"
    two = json.dumps({"where": [link], "nested": {"partial": True}}).encode() + b"\n"
    receipt, rows = collect("json-lines", one + two, *opts, local=True)
    assert not receipt["partial"]
    assert rows[0]["data"]["occurrences"] == [{"line": 1, "pointer": ""}, {"line": 2, "pointer": "/where/0"}]
    part = b'{"partial":true}\n'
    for i, data in enumerate((part + two, two + part, one + b'{"pages_failed":1}\n')):
        assert collect(f"partial-{i}", data, *opts)[0]["partial"]

    private = [link+"?PRIVATE", link+"#PRIVATE", "https://PRIVATE@x.test/"]
    invalid = ["http:/", "http://", "https://:1", "http://[::1]bad", "http://[bad",
               "http://x:test", "http://x:65536", "https://x:", "http://x\\path", "http://a..b",
               "see "+link, link+" "+link, link+" here", "\t"+link, link+"\r", link+"\u200b"]
    excluded = {"nested": {private[0]: link}, "https:": {"": {"PRIVATE": link}}, "x#PRIVATE": link}
    mixed = json.dumps([link, *private, *invalid, excluded]).encode()
    for allow in (False, True):
        name = f"filtered-{allow}"
        receipt, rows = collect(name, mixed, "--links", *(["--include-query"] if allow else []))
        assert receipt["partial"] and receipt["skipped"] == len(invalid) + 6 - 2*allow
        assert receipt["skipped_by_reason"] == dict(query_or_fragment=2-2*allow,
                                                     invalid_or_mixed=len(invalid)+1, private_location=3)
        assert [r["data"]["url"] for r in rows] == [link] + private[:2]*allow
        assert rows[0]["data"]["count"] == 1 and (root/name).read_bytes().count(b"PRIVATE") == 2*allow

    text = ("  "+link+" \r\n\n"+link+"\n"+link+" "+link+"\n"+link+" prose\n\t"+link+"\nother").encode()
    receipt, rows = collect("pasted", text, "--links", "--format", "text")
    assert receipt["skipped"] == 4 and receipt["partial"]
    assert rows[0]["data"]["occurrences"] == [{"line": 1}, {"line": 3}]
    doc = json.dumps({"hits": [{"a": link}], "a": link}).encode()
    for flags in (("--dedupe",), ("--field", "url=/a"), ("--rows", "/hits"), ("--expect", "1")):
        collect("bad", doc, "--links", *flags, fail=True)
    for fmt in ("csv", "tsv"):
        collect("bad", b"url\n"+link.encode()+b"\n", "--links", "--format", fmt, fail=True)
    collect("bad", b"{}", "--include-query", fail=True)
    collect("bad", b"{}", "--format", "text", fail=True)
    for bad in (one+b"{", one+b'{"a":1,"a":2}', json.dumps(excluded).encode(), b"{}", b""):
        collect("bad", bad, *opts, fail=True)
        assert not (root/"bad").exists()

    big = link + "é"*100 + "x"*(4096-len(link)-200)
    assert collect("long", json.dumps([big, big+"x"]).encode(), "--links")[0]["skipped"] == 1
    for n in (64, 65):
        collect(f"depth{n}", b"["*n + one + b"]"*n, "--links", fail=n > 64)
    collect("many", one*10000, *opts)
    collect("bad", one*10001, *opts, fail=True)
    # Leading slash, escaped slash, one byte and 2046 two-byte characters.
    key = "/a"+"é"*2046
    wide = json.dumps({key: link}, ensure_ascii=False).encode()+b"\n"
    collect("wide", wide*512, *opts)
    collect("bad", wide*512+two, *opts, fail=True)
    collect("bad", json.dumps({key+"b": link}).encode(), *opts, fail=True)
    assert not (root/"bad").exists()

    # Instrument the interpreter running the actual embedded program.
    wrapper = root / "audit-python"
    wrapper.write_text("""#!/bin/sh
exec "$REAL_PYTHON" -I -c '
import sys, socket
def guard(event, args):
    if event.startswith("socket."):
        with open("socket-events", "a") as output:
            print(event, file=output)
        raise RuntimeError()
sys.addaudithook(guard)
try:
    socket.getaddrinfo("example.invalid", 80)
except RuntimeError:
    pass
assert sys.argv[1:3] == ["-I", "-c"]
del sys.argv[1:3]
exec(sys.argv.pop(1))
' "$@"
""")
    wrapper.chmod(0o700)
    subprocess.run([binary, "collect", "offline", "--source", "study", "--links"], input=mixed,
                   env=dict(os.environ, LSS_LOCAL_PYTHON=str(wrapper), REAL_PYTHON=sys.executable),
                   cwd=root, capture_output=True, check=True, timeout=10)
    assert (root/"socket-events").read_text().splitlines() == ["socket.getaddrinfo"]


def check_board(d, root, binary, private):
    def board(data, *options, fail=False):
        if isinstance(data, list):
            data = b"".join(json.dumps(c).encode() + b"\n" for c in data)
        run = subprocess.run([binary, "local", "board", *options], cwd=root, input=data,
                             env=dict(os.environ, LSS_LOCAL_PYTHON=sys.executable),
                             timeout=10, capture_output=True)
        assert bool(run.returncode) == fail, run
        assert run.stderr == (diagnostic if fail else b""), run
        if fail:
            assert not run.stdout
        elif "--dataset" in options or "--html" in options or "report" in options or "brief" in options:
            return run.stdout
        else:
            assert len(run.stdout) <= 32768
            return json.loads(run.stdout)

    import pty
    diagnostic = b"Check board options, limits, card fields and references.\n"
    def brief(*docs):
        return board(b"\n".join(json.dumps(doc, indent=2).encode() for doc in docs),
                     "brief", "--topic", "Example Works")

    def post(sid, text):
        return {"id": sid, "url": "https://x.com/sample/status/" + sid, "text": text,
                "author_handle": "PRIVATE", "created_at": "2025-01-01"}

    lead = {"post": post("1", "<script> https://x.com/example/status/2?token=PRIVATE "
                         "(https://twitter.com/sample/status/3) https://bad.invalid/x.com/a/status/4 "
                         "https://x.com.attacker.invalid/a/status/5 https://x.com/a/status/6/extra")}
    thread = {"posts": [post("2", "first"), post("2", "edited")]}
    news = {"hits": [{"title": "Bulletin", "snippet": "Example report",
                      "url": "https://example.org/issue?token=PRIVATE#PRIVATE"}]}
    comments = {"post": {"url": "https://reddit.com/comments/ab", "title": "Discussion", "subreddit": "demo"},
                "comments": [{"id": "c1", "body": "Details"}]}
    data = brief(lead, news, comments, thread, lead)
    assert data == brief(thread, news, comments, lead) and b"PRIVATE" not in data
    assert b"<script>" not in board(data, "show", "--html")
    result = board(data, "show")
    assert result["total"] == 8, result
    cards = {i["card"]["id"]: i["card"] for i in result["items"]}
    assert {k for k in cards if k.startswith("missing-")} == {"missing-3"}
    summary = next(c for c in cards.values() if c["text"].startswith("<script>"))
    assert {cards[l["to"]]["text"] for l in summary["links"] if l["rel"] == "cites"} == {
        "Check missing X source 3", "first", "edited"}
    assert b"unverified" in data and b"Reported 2025-01-01" in data and b"comment c1" in data
    assert not any(c["kind"] == "evidence" for c in cards.values())
    assert b"plain body" in brief(dict(lead, article={"plain_text": "plain body"}))
    many = " ".join("https://x.com/sample/status/" + str(i) for i in range(2, 31))
    limited = brief({"posts": [post("1", many)]})
    assert b"more references" in limited and board(limited)["total"] == 17
    link = "https://x.com/example/status/42"
    cited = {"post": post("42", "source")}
    for text in ("Source: " + link + ".", "(see source " + link + "),", 'Source: "' + link + '"', "<" + link + ">", "'" + link + "'"):
        quote = {"post": post("1", text)}
        assert b"missing-42" in brief(quote)
        assert b"missing-42" not in brief(quote, cited) and b'"cites"' in brief(quote, cited)
    nested = {"post": dict(post("1", "summary"), article={"plain_text": "Details " + link}),
              "article": {"title": "Report"}}
    assert b"missing-42" in brief(nested) and b"Details" in brief(nested) and b"Report" in brief(nested)
    nested["article"]["preview_text"] = "Only a preview"
    for docs in ((nested,), (nested, cited)):
        result = brief(*docs)
        assert b"Report" in result and b"Details" in result and b"Only a preview" not in result
        assert (b"missing-42" in result) == (len(docs) == 1)
        assert b'"cites"' in result
    reversed_fields = {"article": {"plain_text": "Full body"},
                       "post": dict(post("1", "summary"), article={"preview_text": "Ignored"})}
    assert b"Full body" in brief(reversed_fields) and b"Ignored" not in brief(reversed_fields)

    def discussion(text):
        return dict(comments, comments=[{"id": "c1", "body": text}])

    for path in ("a(b)?token=PRIVATE", "search?q=(annual)&token=PRIVATE", "a(b(c))#PRIVATE"):
        result = brief(discussion("[report](https://example.org/" + path + ")—retained"))
        assert b"PRIVATE" not in result and "[report]([link])—retained".encode() in result
    opinions = [discussion("(see " + link + ")—" + word) for word in ("approved", "rejected")]
    result = brief(*opinions)
    assert b"approved" in result and b"rejected" in result
    assert board(result, "--backlinks", "missing-42")["total"] == 2
    assert b"missing-42" not in brief(*opinions, cited)
    # U+1FAE8 became printable in Unicode 15. Preserve it even as a standalone post.
    symbol = "\U0001fae8"
    recent = {"post": dict(post("5", symbol), created_at=symbol)}
    result = board(json.dumps(recent).encode(), "brief", "--topic", symbol)
    assert result.count(b"[U+1FAE8]") == 3 and board(result)["total"] == 2
    conflicting = [dict(comments, comments=[{"id": "c1", "body": "[report](https://example.org)—" + word}])
                   for word in ("approved", "rejected")]
    evidence = brief(*conflicting)
    assert b"approved" in evidence and b"rejected" in evidence and board(evidence)["total"] == 4
    titles = {"hits": [{"title": link, "snippet": link, "url": "https://example.org/report"}]}
    for doc in [titles, {"post": post("1", link + "'other")}, {"post": post("1", "prefix" + link)},
                {"post": post("1", "summary"), "article": {"title": link}}]:
        assert b"missing-42" not in brief(doc) and b'"cites"' not in brief(doc, cited)
    versions = {"posts": [post("2", str(i)) for i in range(15)]}
    limited = brief(lead, versions)
    assert b"more references" in limited and board(limited, "--backlinks", "missing-3")["total"] == 1
    raw = json.dumps(lead).encode()
    last = b'{"hits":[]}'
    maximum = raw.ljust(8 << 20)
    assert board(maximum, "brief", "--topic", "Example Works") == brief(lead)
    assert board(raw + last*1999, "brief", "--topic", "Example Works") == brief(lead)
    for invalid in (b'{}', b'{"hits":[],"hits":[]}', b'{"posts":', maximum[len(raw):]+b" ",
                    last*2000, json.dumps({"post": dict(comments["post"], subreddit=None)}).encode(),
                    *(json.dumps(titles).replace("example.org",host).encode()
                      for host in ("PRIVATE@example.org","example.org:invalid","example.org:65536")),
                    *(json.dumps(dict(cited, article=a)).encode() for a in (False, {"plain_text": []}))):
        board(raw + invalid, "brief", "--topic", "test", fail=True)

    master, slave = pty.openpty()
    try:
        script = Path(__file__).resolve().parent / "lss-board"
        for cmd in ([binary, "local", "board"], [sys.executable, "-I", script]):
            def terminal(*args):
                return subprocess.run([*cmd, *args], stdin=slave, cwd=root, capture_output=True,
                                      env=dict(os.environ, LSS_LOCAL_PYTHON=sys.executable), timeout=5)
            for prefix in ([], ["report"]):
                help_result = terminal(*prefix, "--help")
                assert help_result.returncode == 0 and help_result.stdout and not help_result.stderr, help_result
                if prefix:
                    assert b"--question" in help_result.stdout
            for request in ([], ["report", "--question", "q", "--run", "r", "--source", "s",
                                 "--owner", "a", "--query", "term"]):
                r = terminal(*request)
                assert r.returncode == 2 and not r.stdout and r.stderr == diagnostic, r
    finally:
        os.close(master)
        os.close(slave)

    q = dict(id="q", kind="question", text="Match?", owner="A")
    log = dict(id="s", kind="search", owner="B", source="Index", locator="p. 8", text="name",
               status="blocked", links=[dict(rel="investigates", to="q")])
    ev = dict(id="e", kind="evidence", text="</p><script>", owner="B", source="register",
              locator="row 2", links=[dict(rel="challenges", to="q")])
    cards = [q, dict(q, id="n"), dict(q, id="u"), dict(q, id="l"), ev, log,
             dict(log, id="l1", links=[dict(rel="investigates", to="l")]),
             dict(log, id="n1", status="no_hits", links=[dict(rel="investigates", to="n")]),
             dict(log, id="s2", status="hits"), dict(log, id="s3", status="no_hits"),
             dict(ev, id="e2", links=[dict(rel="supports", to="q")])]
    gaps = board(cards + [dict(q, id="b", owner="B")], "gaps", "--owner", "a")
    assert gaps == board(cards[::-1] + [q], "gaps")
    stats = [row["coverage"] for row in gaps["items"]]
    assert [r["state"] for r in stats] == ["limited_attempts", "no_hits_in_scope", "hits_to_assess", "unsearched"]
    assert stats[2]["supports"] == stats[2]["challenges"] == stats[2]["incomplete"] == 1
    assert board(cards, "show", "--near", "q", "--hops", "0")["items"] == gaps["items"][2:3]
    assert board(cards, "show", "--near", "e", "--kind", "question")["total"] == 1
    assert board(cards, "show", "--status", "BLOCKED", "--query", "INDEX")["total"] == 2
    definition = dict(q, kind="definition", term="Witness")
    assert board([dict(definition, labels=["working"])], "show", "--label", "WORKING")["total"] == 1
    html = board(cards, "show", "--html")
    assert b"<script>" not in html and b"&lt;script&gt;" in html and b'href="#c-q"' in html
    import re
    assert b"no_hits" not in html and b"offset 0" not in html
    sentence = "Statement with a long source name. " * 4 + "Four other residents."
    assert board([q, dict(ev, text=sentence)], "show", "--html").count(sentence.encode()) == 2
    assert b'Supported by</b><a href="#c-e2">' in html and b'Challenged by</b><a href="#c-e">' in html
    assert b'challenges</b><a href="#c-q">' in html and b'investigates</b><a href="#c-q">' in html
    assert b'No search logged' in html and b'No hits in checked scope' in html
    assert b'Search (blocked)' in html and b'href="#top"' in html
    ids = re.findall(b' id="([^"]+)"', html)
    assert len(ids) == len(set(ids)) and set(re.findall(b'href="#([^"]+)"', html)) <= set(ids)
    source = dict(definition, id="src", source="Ledger", locator="p. 7", links=[dict(rel="cites", to="hint")])
    hint = dict(q, id="hint", kind="hint", text="A"*4000, source="Text", locator="page 7, line 1")
    task = dict(q, id="job", kind="task", owner="A & B", text="Check census")
    view = board([source, hint, dict(definition, labels=["working"]), task], "show", "--html")
    for part in (b"Working definition", b"Sourced definition", b"Ledger<small>p. 7",
                 b"Unverified hint", b"Search hint, page 7", b"Task", b"A &amp; B", b"#c-job"):
        assert part in view
    subset = board([q, dict(q, id="r"), dict(ev, links=[dict(rel="cites", to="q"), dict(rel="cites", to="r")])],
                   "show", "--limit", "1", "--owner", "B", "--html")
    assert b"outside filter" in subset and b'href="#c-q"' not in subset
    page1 = board([q, ev], "show", "--limit", "1", "--html")
    assert b"another page" in page1 and b'href="#c-q"' not in page1
    page2 = board([q, ev], "show", "--offset", "1", "--html")
    assert b"1 more incoming on another page" in page2 and b'href="#c-e"' not in page2
    record = dict(ev, id="x", owner="A", links=[dict(rel="supports", to="q")])
    mixed = board([q, record, dict(record, id="y", owner="B")],
                  "show", "--owner", "A", "--limit", "1", "--html")
    assert b"1 more incoming on another page" in mixed and b"1 more incoming outside filter" in mixed
    assert b"#c-x" not in mixed and b"#c-y" not in mixed and b"register" not in mixed
    bundle = board(cards, "show", "--kind", "evidence", "--dataset")
    assert bundle == board(cards[::-1], "show", "--kind", "evidence", "--dataset")
    assert list(map(json.loads, bundle.splitlines())) == [
        {"card": c, "outside": True} for c in cards if c["kind"] == "evidence"]
    for rel in ("supports", "challenges"):
        linked = dict(ev, links=[dict(rel=rel, to="q")])
        for kind in ("question", "theory", "hypothesis"):
            pair = [linked, dict(q, kind=kind)]
            rows = board(pair, "show", "--dataset").splitlines()
            assert list(map(json.loads, rows)) == [dict(card=c, outside=False) for c in pair]
        board([q, dict(q, id="t", kind="task"), dict(ev, links=[dict(rel=rel, to="t")])],
              "show", "--dataset", fail=True)
    cycle = [dict(q, id=k, links=[dict(rel="relates", to=t)]) for k, t in zip("abc", "bca")]
    assert board(cycle, "show", "--near", "a", "--hops", "4")["total"] == 3
    many = [q] + [dict(ev, id=f"r{i:03}", text="a" * 6500) for i in range(213)]
    assert board(many, "show", "--kind", "question")["items"][0]["inbound"] == 213
    board(many, "show", "--backlinks", "q", "--limit", "51", fail=True)
    for args, count in [(("--backlinks", "q"), 213), (("--kind", "evidence"), 13)]:
        offset, ids = 0, []
        while True:
            batch = board(many[:count + 1], "show", *args, "--offset", str(offset))
            assert batch["total"] == count
            if "--backlinks" in args:
                assert len(batch["items"]) == min(50, count - offset)
            ids += [r["from"] if "from" in r else r["card"]["id"] for r in batch["items"]]
            if not batch["more"]:
                assert batch["next_offset"] is None
                break
            assert batch["next_offset"] == len(ids) > offset
            offset = len(ids)
        assert ids == [c["id"] for c in many[1:count + 1]]
    for bad in ([q, dict(q, text="collision")], [log], [q, dict(ev, source="")], [definition],
                b'{"id":"x","id":"y","kind":"hint","owner":"A","text":"test"}',
                json.dumps(q).encode() + b'\n' + json.dumps(ev).replace('"to":', '"to":"u","to":').encode(),
                b"{}", b'{"PRIVATE":', [dict(q, text="x"*8192)], [q]*20001, many * 7):
        board(bad, "show", fail=True)
    missing = subprocess.run([binary, "local", "board", "show", "--dataset"], input=b"", cwd=root,
                             env=dict(os.environ, LSS_LOCAL_PYTHON=str(root/"PRIVATE")), capture_output=True)
    assert missing.returncode == 2 and not missing.stdout and missing.stderr and b"PRIVATE" not in missing.stderr
    chain = [q, dict(q, id="s", links=[dict(rel="relates", to="q")]),
             dict(q, id="t", links=[dict(rel="relates", to="s")])]
    for hops, expected in enumerate([["q"], ["q", "s"], ["q", "s", "t"]]):
        items = board(chain, "show", "--near", "q", "--hops", str(hops))["items"]
        assert [x["card"]["id"] for x in items] == expected
    board(chain, "show", "--near", "q", "--hops", "5", fail=True)

    def report(data, query="family", question="q", fail=False):
        output = board(data, "report", "--question", question, "--run", "r", "--owner", "a",
                       "--source", "Report", "--query", query, fail=fail)
        if not fail:
            return list(map(json.loads, output.splitlines()))

    raw = "Family defined, p. 8\r\n\fHeading\r\nFami\u00adly   defined.\f".encode()
    log, toc, clue = report(raw)
    assert log["status"] == "hits" and hashlib.sha256(raw).hexdigest() in log["locator"]
    assert clue["kind"] == "hint" and clue["locator"] == "page 2, line 2"
    assert clue["text"] == "Family defined." and toc["locator"] == "page 1, line 1"
    replay = [q, log, toc, clue]
    cov = board(replay, "gaps")["items"][0]["coverage"]
    assert cov["state"] == "hits_to_assess" and cov["supports"] == 0
    assert board(replay, "show", "--backlinks", "r")["items"] == [
        {"from": c["id"], "rel": "cites"} for c in (toc, clue)]
    assert board(replay, "show", "--backlinks", "q")["items"] == [
        {"from": "r", "rel": "investigates"}, {"from": "r.1.1", "rel": "relates"},
        {"from": "r.2.2", "rel": "relates"}]
    hints = board(replay, "show", "--label", "unverified")["items"]
    assert [h["card"] for h in hints] == [toc, clue]
    assert all(c["source"] == "Report" and c["labels"] == ["unverified"] for c in (toc, clue))
    empty, = report(b"")
    assert empty["status"] == "partial" and "0 matching lines, 0 supplied" in empty["locator"]
    assert hashlib.sha256(b"").hexdigest() in empty["locator"]
    long, = report(b"x"*65531 + b"family")
    assert long["status"] == "partial" and "1 matching lines, 0 supplied" in long["locator"]
    assert report(b"x"*65537)[0]["status"] == "no_hits"
    spaced, hint = report("return\u202fvisits".encode(), "return\t visits")
    assert spaced["text"] == hint["text"] == "return visits"
    for separator in ("\x0b", "\x1c", "\x85", "\u2028", "\u2029"):
        report(("return" + separator + "visits").encode(), fail=True)
        report(raw, "return" + separator + "visits", fail=True)
    assert report(raw + b"\f")[0]["status"] == "partial"
    assert report(b"other")[0]["status"] == "no_hits"
    over, = report(b"a"*3000 + b"Family")
    assert over["status"] == "partial" and "1 matching lines, 0 supplied" in over["locator"]
    exact = report((b"a"*2994 + b"family\n")*50)
    assert len(exact) == 51 and exact[0]["status"] == "hits"
    mixed = report(b"a"*3000 + b"family\n" + b"family\n"*50)
    assert mixed[0]["status"] == "partial" and "51 matching lines, 49 supplied" in mixed[0]["locator"]
    assert [card["locator"] for card in mixed[1:]] == [f"page 1, line {i}" for i in range(2, 51)]
    for at_limit in (b"a"*(8 << 20), b"x\f"*20000, b"x\n"*250000):
        assert report(at_limit)[0]["status"] == "no_hits"
    across = ("x"*1023 + "e\u0301\u0316\ufb01").encode()
    assert report(across, "é\u0316fi")[0]["status"] == "hits"
    reordered, = report(("a" + "\u0301"*1000000 + "\u0316"*1000000 + " family").encode())
    assert reordered["status"] == "partial" and "1 matching lines" in reordered["locator"]
    cap = report(b"family\n"*51)
    assert len(cap) == 51 and cap[0]["status"] == "partial"
    for bad in (b"family\n\xff", b"family\rPRIVATE\0", b"\f"*20001, b"\n"*250001, b"x"*(8388608+1)):
        report(bad, fail=True)
    for term in ("\u00ad", " "):
        report(raw, term, fail=True)
    report(raw, question="r.1.1", fail=True)
    board(b'x\nx'+b'"'*2998, "report", "--question", "q", "--run", "r", "--query", "x",
          "--source", "\U00010000"*512, "--owner", '"'*200, fail=True)


def check_archive(d, root, binary, private):
    import io, zipfile
    ged = "0 HEAD\n1 CHAR UTF-16\n0 @I1@ INDI\n1 NAME Zoë /Lopes/\n1 BIRT\n2 PLAC Vila\n0 TRLR\n"
    def archive_bytes(entries, method=zipfile.ZIP_DEFLATED, pipe=False):
        class Stream(io.BytesIO):
            def seek(self,*args):
                raise io.UnsupportedOperation
        buf = Stream() if pipe else io.BytesIO()
        with zipfile.ZipFile(buf, "w", method) as z:
            for name, data in entries:
                z.writestr(name, data)
        return buf.getvalue()

    def archive(data, term="Vila", *args, fail=False):
        before = set(root.rglob("*"))
        p = subprocess.run([binary, "local", "archive", term, *args], input=data, cwd=root,
                           env=dict(os.environ, LSS_LOCAL_PYTHON=sys.executable),
                           capture_output=True, timeout=12)
        assert set(root.rglob("*")) == before
        assert bool(p.returncode) == fail and not p.stderr and b"PRIVATE" not in p.stdout, p
        assert len(p.stdout) <= 32768
        obj = json.loads(p.stdout)
        if fail:
            assert list(obj) == ["error"]
        else:
            assert obj["sha256"] == hashlib.sha256(data).hexdigest() and obj["safety_notice"]
            return obj

    records = [("folder/", b""), ("folder/list.csv", "source,place\n1,Vila\n2,東京\n"),
               ("Tree.ged", ged.encode("utf-16")), ("Vila.xyz", b"\x00\x93"),
               ("notes", "Gedcom\nCafe\u0301 1228\nVi\nla"), ("later.txt", "x"*64000+" vila")]
    for pipe in (True,False):
        data = archive_bytes(records,pipe=pipe)
        report = archive(data, "vila", "--limit","1")
        assert report["matched"] == 4 and report["files"] == 5 and report["searched"] == 4
        assert report["partial"] and report["next"] == 1 and report["hits"][0]["line"] == 2
        tail = archive(data,"Vila","--after","1")
        assert not tail["more"] and [r["member"] for r in tail["hits"]] == [2,3,5]
        assert tail["hits"][0]["line"] == 6 and tail["hits"][1]["name_match"]
        assert tail["hits"][-1]["excerpt"].endswith(" vila")
        assert archive(data, "CAFÉ")["hits"][0]["line"] == 2
        assert archive(data, "東京")["hits"][0]["line"] == 3
        names = archive(data, "Vila","--names-only")
        assert names["matched"] == 1 and not names["partial"] and "sha256" not in names["hits"][0]
    for gap in ("\u00a0", "\u202f", "\u3000"):
        record = "0 HEAD\n0 @I1@ INDI\n1 RESI\n2 PLAC Vila\n2 DATE ABT"+gap+"1798\n0 TRLR\n"
        data = archive_bytes([("gedcom.ged", record)])
        assert archive(data, "Vila")["hits"][0]["line"] == 4
        assert archive(data, "abt 1798")["hits"][0]["line"] == 5
    data = archive_bytes([("史料　Straße.txt", "ß"*512+" Straße")])
    item, = archive(data, "STRASSE")["hits"]
    assert item["name_match"] and item["excerpt"].endswith(" Straße")
    assert archive(data, "史料 Straße", "--names-only")["matched"] == 1
    broken = archive_bytes([("x", "found\nother"+"\u0300"*65)])
    for word in ("found", "absent"):
        assert archive(broken, word)["skipped"] == {"normalization":1}
    assert archive(archive_bytes([("x", "a"*65537)]))["skipped"] == {"line_limit":1}
    assert archive(archive_bytes([("x", "Vila\nbad\u202e")]))["skipped"] == {"control":1}
    for method in (zipfile.ZIP_STORED,zipfile.ZIP_DEFLATED):
        buf = bytearray(archive_bytes([("vila1",b"first"),("vila2",b"last text")], method))
        buf[buf.rindex(b"PK\x03\x04")+35] ^= 1
        assert archive(buf,"vila","--names-only")["matched"] == 2
        archive(buf,"vila","--limit","1",fail=True)
    link = zipfile.ZipInfo("alias")
    link.external_attr = 0o120777 << 16
    for name in ("../PRIVATE", "/PRIVATE", "C:/PRIVATE", "A\\B", "x/./z", "x//z",
                 "a\u202eb", "x"*1025, "x"*40000, "a/"*64+"x", link):
        archive(archive_bytes([(name,b"Vila")]),"Vila","--names-only",fail=True)
    for x,y in [("X","x"), ("Café","Cafe\u0301"), ("ab","ab/c"), ("ab/c","ab")]:
        archive(archive_bytes([(x,b""),(y,b"")]),fail=True)
    assert archive(archive_bytes([("a/"*63+"x",b"Vila")]))["matched"] == 1
    data = archive_bytes([(f"{n:02}"+'"'*1022,'"'*64+"Vila") for n in range(28)])
    first = archive(data,"Vila","--limit","50")
    assert first["more"] and first["hits"] and first["matched"] == 28
    assert archive(data,"Vila","--after",str(first["next"]))["hits"][0]["member"] == first["next"]+1
    archive(data, "x"*129,fail=True)
    archive(data[:-3],fail=True)
    archive(data+b"PRIVATE",fail=True)
    for q, word in [("각"*128, "각"*128), ("ß"*128, "ss"*128), ("ﬃ"*128, "ffi"*128)]:
        hit, = archive(archive_bytes([("text","1\r2\r\n3\n"+"x"*100+word)]),q)["hits"]
        assert hit["line"] == 4
        if q.startswith("ﬃ"):
            assert hit["match_clipped"] and hit["excerpt"] == word[:256]
        else:
            assert q.casefold() in hit["excerpt"].casefold() and "match_clipped" not in hit
    assert archive(archive_bytes([("text","Vila\u2028end")]))["skipped"] == {"control":1}
    # Reject unaccounted bytes and contradictory interpretations before any results.
    import struct
    dirflag = zipfile.ZipInfo("Vila")
    dirflag.external_attr = 16
    odd = [archive_bytes([(dirflag, b"")])]
    for key in (1, 0x7075, 0x5554):
        info = zipfile.ZipInfo("Vila")
        info.extra = struct.pack("<HH", key, 0)
        z = bytearray(archive_bytes([(info, b"")]))
        struct.pack_into("<H", z, 34, 0x7075 if key == 0x5554 else 0x5554)
        odd.append(z)
    z = archive_bytes([("Vila", b"")])
    index = z.index(b"PK\x01\x02")
    for i in (0, index):
        gap = bytearray(z[:i]+b"X"+z[i:])
        struct.pack_into("<I", gap, len(gap)-6, index+1)
        struct.pack_into("<I", gap, index+43, int(i == 0))
        odd.append(gap)
    # Even after the page fills, require one unambiguous interpretation of each path.
    import zlib
    first = ("Vila.txt", b"Vila")
    dos = zipfile.ZipInfo("hidden/")
    dos.create_system, dos.external_attr = 0, 0x20
    odd.extend([archive_bytes([first,(dos,b"")]),
                archive_bytes([first,("re\u034fport",b"")]),
                archive_bytes([first,("ß\u0301.txt",b""),("sś.txt",b"")])])
    empty = bytearray(archive_bytes([first,(dos,b"")]))
    struct.pack_into("<I",empty,empty.rindex(b"PK\x01\x02")+38,0)
    assert archive(empty)["files"] == 1
    # A Unix link declaration can be present in only one header.
    meta = struct.pack("<HIHH", 0o120777, 6, 0, 0) + b"target"
    link = zipfile.ZipInfo("tail")
    link.extra = struct.pack("<HHI", 0x756e, len(meta)+4, zlib.crc32(meta)) + meta
    raw = archive_bytes([first,(link,b"")])
    for off in (raw.rindex(b"PK\x03\x04")+34, raw.rindex(b"PK\x01\x02")+50):
        odd.append(raw[:off]+b"ux"+raw[off+2:])
    raw = archive_bytes([first,("tail",b"abc"*10000)])
    local, central = raw.rindex(b"PK\x03\x04"), raw.rindex(b"PK\x01\x02")
    for edits in [[(local+4,99)],[(local+4,99),(central+6,99)],
                  [(local+22,0xffffffff),(central+24,0xffffffff)]]:
        changed = bytearray(raw)
        for at, val in edits:
            struct.pack_into("<H" if val == 99 else "<I", changed, at, val)
        odd.append(changed)
    tiny = bytearray(raw)
    for at in (local+22,central+24):
        struct.pack_into("<I",tiny,at,1)
    archive(tiny,"Vila","--limit","1",fail=True)
    commented = raw[:-2] + b"\x04\x00PK\x05\x06"
    assert archive(commented)["matched"] == 1
    text = "x"*300 + "ß\u0301"*64
    folded, = archive(archive_bytes([("ß\u0301.txt",text)]),"sś"*64)["hits"]
    assert folded["name_match"] is False and folded["excerpt"].endswith(text[300:])
    assert archive(archive_bytes([("ß\u0301.txt","x")]),"sś","--names-only")["matched"] == 1
    cap = 32 << 20
    budget = archive_bytes([("over",b"x"*(cap+1)), ("max",b"x"*cap),
                            ("near",b"x"*(cap-4)), ("skip","Vila!"), ("tail","Vila")])
    report = archive(budget)
    assert report["skipped"] == {"line_limit":2, "size":2} and report["searched"] == 1
    assert report["matched"] == 1 and report["hits"][0]["member"] == 5 and report["partial"]
    for item in odd:
        archive(item, "Vila", "--limit", "1", fail=True)
        archive(item, "Vila", "--names-only", "--limit", "1", fail=True)
    # A forged count must fail before ZipFile allocates per-entry objects.
    import runpy
    from unittest.mock import patch
    tools = runpy.run_path(str(Path(__file__).resolve().parents[1]/"crates/lss-cli/src/local/zip_input.py"))
    forged = bytearray(archive_bytes([(str(i),b"") for i in range(4097)]))
    forged[-14:-10] = b"\x01\x00"*2
    with patch.object(zipfile, "ZipFile", side_effect=AssertionError("opened oversized directory")):
        try:
            tools["directory"](forged)
        except ValueError:
            pass
        else:
            raise AssertionError("inconsistent ZIP count accepted")
    archive(forged, fail=True)
    # Every eligible line must pass the same decoding and folding limits after a hit.
    long_mark = archive_bytes([("x","found\nİ"+"\u0300"*64)])
    for term in ("found","absent"):
        assert archive(long_mark,term)["skipped"] == {"normalization":1}
    for incomplete in (b"\xef", b"\xef\xbb"):
        assert archive(archive_bytes([("x",incomplete)]))["skipped"] == {"encoding":1}
    text = "s"*253+"ß\u0316\u0301"
    hit, = archive(archive_bytes([("x","x"*100+text)]),"ß"*127+"ś")["hits"]
    assert hit["excerpt"] == text and "match_clipped" not in hit
    for first,second in [("Café","Cafe\u0301"),("Cafe\u0301","Café")]:
        files = [(first+"/one",b"Vila"),(second+"/two",b"")]
        for extra in [[],[(first+"/",b"")]]:
            for args in [(),("--names-only",)]:
                archive(archive_bytes(files+extra),"one","--limit","1",*args,fail=True)
        assert archive(archive_bytes([(first+"/one","Vila"),(first+"/two","Vila")]))["matched"] == 2
    note = zipfile.ZipInfo("Vila")
    note.comment = b"PK\x06\x07"+b"\0"*16
    for args in [(),("--names-only",)]:
        assert archive(archive_bytes([(note,b"Vila")]),"Vila",*args)["matched"] == 1

    # A final directory listing cannot catch transient writes or network calls.
    local = Path(__file__).resolve().parents[1]/"crates/lss-cli/src/local"
    code = "\n".join((local/f).read_text() for f in ("zip_input.py","archive.py"))
    guard = """
import os, sys, argparse, hashlib, json, re, stat, unicodedata, zipfile, zlib, encodings.cp437
def audit(event, args):
    if event.startswith(('socket.', 'subprocess.', 'os.system', 'os.exec', 'os.posix_spawn',
                         'os.spawn', 'os.mkdir', 'os.link', 'os.rename', 'os.remove', 'os.symlink')):
        os._exit(70)
    if event == 'open' and args[2] & (os.O_WRONLY | os.O_RDWR | os.O_CREAT | os.O_TRUNC):
        os._exit(71)
sys.addaudithook(audit)
exec(sys.argv.pop(1))
"""
    nested = archive_bytes([("inside.zip",archive_bytes([("letter","nested word")]))])
    p = subprocess.run([sys.executable,"-I","-B","-c",guard,code,"nested word"],
                       input=nested,cwd=root,capture_output=True,timeout=10)
    assert p.returncode == 0 and not p.stderr and not json.loads(p.stdout)["hits"]


def check_mesh(d, root, binary, private):
    import struct

    def mesh(data, *args, fail=False):
        proc = subprocess.run([binary, "local", "mesh", "stl", *map(str, args)], input=data, cwd=root,
                              env=dict(os.environ, LSS_LOCAL_PYTHON=sys.executable, PYTHONPATH=d),
                              capture_output=True, timeout=10)
        assert bool(proc.returncode) == fail and not proc.stderr and b"PRIVATE" not in proc.stdout
        assert len(proc.stdout) <= 32768
        result = json.loads(proc.stdout)
        if fail:
            assert set(result) == {"error"}
        else:
            assert result["sha256"] == hashlib.sha256(data).hexdigest() and result["size"] == len(data)
        return result

    def record(x):
        return struct.pack("<12fH", 0, 0, 1, x, 0, 0, x+4, 0, 0, x, 4, 0, 65535)

    header = b"solid PRIVATE\xff".ljust(80) + struct.pack("<I", 2)
    raw = header + record(0) + record(5)
    for tail in (b"", b"\n", b"\r\n"):
        page = mesh(raw + tail, "--limit", 1)
        assert page["encoding"] == "binary" and page["faces"] == page["matched"] == 2
        assert page["trailer_bytes"] == len(tail) and page["more"] and page["next"] == 1
        hit = page["hits"][0]
        assert hit["offset"] == 84 and hit["length"] == 50 and hit["attribute"] == 65535
        assert hit["normal"] == [0, 0, 1] and hit["vertices"] == [[0, 0, 0], [4, 0, 0], [0, 4, 0]]
    assert mesh(raw, "--after", 1)["hits"] == mesh(raw, "--at", 134)["hits"]
    assert mesh(raw, "--face", 1)["hits"] == [hit] and mesh(raw, "--at", 83)["matched"] == 0
    assert mesh(raw, "--box", 1, 1, -1, 2, 2, 1)["hits"] == [hit]
    assert mesh(raw, "--box", 2, 2, 0, 2, 2, 0)["hits"] == [hit]
    assert not mesh(raw, "--box", 3, 3, -1, 4, 4, 1)["matched"]
    assert not mesh(raw, "--box", -1e9, -1e9, "1e-1", 1e9, 1e9, 1e9)["matched"]
    import itertools
    for vertices, box in [
        (((-4, 3, -4), (-2, 4, -4), (2, -6, 0)), (-2, -3, -2, -1, -1, 0)),
        (((-11, -54, 9), (4, 21, -6), (6, 31, -8)), (0, 1, -2, 0, 1, -2)),
    ]:
        data = bytearray(bytes(80)+struct.pack("<I", 6))
        for points in itertools.permutations(vertices):
            data.extend(struct.pack("<12fH", 0, 0, 1, *sum(points, ()), 0))
        assert mesh(data, "--box", *box)["matched"] == 6
    for bad in (raw[:-1], raw+b"X", b"solid\n", header+record(0)+record(float("nan")),
                header+record(0)+record(2e9), header+record(0)+record(float("inf"))):
        mesh(bad, "--face", 1, fail=True)
    for args in (("--box", 0, 0, 0, 1, 1, -1), ("--box", 0, 0, 0, 1, 1, "nan"),
                 ("--face", 1, "--at", 84), ("--face", 0), ("--limit", 33),
                 ("--limit", 1, "--limit", 2), ("--PRIVATE",), ("--at", -1)):
        mesh(raw, *args, fail=True)

    opening = "solid 月球\r\n\r\n".encode()
    face = (b"  facet normal 0 0 1\r\nouter loop\r\nvertex 0 0 0\r\n\r\nvertex 4 0 0\r\n"
            b"vertex 0 4 0\r\nendloop\r\n endfacet  \r\n")
    text = opening + face + "\r\nendsolid 月球\r\n".encode() + b"solid B\n" + face + b"ENDSOLID"
    first = mesh(text, "--at", len(opening))["hits"]
    assert first[0]["length"] == len(face) and first[0]["name"] == "月球" and first[0]["solid"] == 1
    assert first[0]["offset"] == len(opening) and first[0]["vertices"] == hit["vertices"]
    assert mesh(text, "--at", len(opening+face)-1)["hits"] == first
    for offset in (len(opening)-1, len(opening+face)):
        assert not mesh(text, "--at", offset)["matched"]
    assert mesh(text, "--face", 2)["hits"][0]["solid"] == 2
    broken = opening+face+b"endsolid Moon.stl"
    mesh(broken, fail=True)
    result = mesh(broken, "--recover-labels")
    assert result["label_mismatches"] == 1 and result["hits"] == first
    assert result["first_mismatch"] == dict(solid=1, opening=0, closing=len(opening+face))
    mesh(broken+b"\nsolid A\n"+face, "--recover-labels", fail=True)
    assert mesh(text.replace(b"vertex 4", b"vertex 1e9"))["faces"] == 2
    assert mesh(b" "*4094+b"\r\n"+text)["faces"] == 2
    for bad in (text[:-3], text.replace(b"vertex 4", b"vertex 1000000000.00000001"),
                text.replace(b"vertex 4", b"vertex 1e-400"),
                text.replace(b"4 0 0", b"4 0 0 garbage"), b" "*4095+b"\r\n"+text,
                b"solid \xff\n"+face+b"endsolid", b"solid "+b"x"*513+b"\n"+face+b"endsolid"):
        mesh(bad, fail=True)

    long_names = b"solid "+b'"'*512+b"\n"+face*71+b"endsolid"
    seen = []
    while True:
        page = mesh(long_names, "--limit", 32, "--after", len(seen))
        assert page["matched"] == 71 and 0 < len(page["hits"]) < 32
        seen.extend(row["face"] for row in page["hits"])
        if not page["more"]:
            assert page["next"] is None
            break
        assert page["next"] == len(seen) <= 71
    assert seen == list(range(1, 72))


def check_generation(d, root, binary, private):
    import base64, io, struct, zipfile, zlib
    error = {"error": "Check local inputs, optional packages and docs/local.md"}
    env = dict(os.environ, LSS_LOCAL_PYTHON=sys.executable)

    def check(mode, data, claim="unknown", *evidence):
        p = subprocess.run([binary, "local", "generation", mode], input=data, cwd=root,
                           env=env, capture_output=True, timeout=10)
        assert not p.stderr and b"PRIVATE" not in p.stdout and len(p.stdout) < 1024, p
        obj = json.loads(p.stdout)
        if claim is None:
            assert p.returncode == 2 and obj == error, p
        else:
            assert p.returncode == 0 and obj["safety_notice"] and obj == dict(
                format=mode, claim=claim, verified=False, evidence=sorted(evidence),
                sha256=hashlib.sha256(data).hexdigest(),
                safety_notice="Untrusted declarations. No signature or authorship verified. Missing evidence proves nothing."), p

    ns = "http://schemas.openxmlformats.org/"
    link = f'<Relationship Id="rId1" Type="{ns}officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>'
    content = "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"
    def docx(text, links=link, kind=content, before="", after="", duplicate=False, understate=False,
             codec=None, defaults="", total=None):
        buf = io.BytesIO()
        doc = (f'<w:document xmlns:w="{ns}wordprocessingml/2006/main"><w:body>{before}<w:p>'
               f'<w:r><w:t>{text[:4]}</w:t></w:r><w:r><w:t>{text[4:]}</w:t></w:r></w:p>'
               f'{after}<w:p><w:r><w:t>PRIVATE</w:t></w:r></w:p></w:body></w:document>').encode()
        if codec:
            doc = ('\ufeff<?xml version="1.0" encoding="UTF-16"?>'+doc.decode()).encode(codec)
        with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as z:
            z.writestr("_rels/.rels", f'<Relationships xmlns="{ns}package/2006/relationships">{links}</Relationships>')
            override = f'<Override PartName="/word/document.xml" ContentType="{kind}"/>' if kind else ""
            z.writestr("[Content_Types].xml", f'<Types xmlns="{ns}package/2006/content-types">{defaults}{override}</Types>')
            if total:
                doc += b" "*(total-len(doc)-sum(f.file_size for f in z.infolist()))
            if duplicate:
                z.writestr("WORD/document.xml", doc)
            z.writestr("word/document.xml", doc+b" " if understate else doc)
        data = bytearray(buf.getvalue())
        if understate:
            for pos in (data.rindex(b"PK\x03\x04")+14, data.rindex(b"PK\x01\x02")+16):
                struct.pack_into("<I", data, pos, zlib.crc32(doc))
                struct.pack_into("<I", data, pos+8, len(doc))
                assert struct.unpack_from("<I", data, pos+4)[0] == z.getinfo("word/document.xml").compress_size > 0
        return data

    for noun in ("text", "document"):
        for verb, label in (("generated by", "generated"), ("edited with", "edited")):
            line = f"This {noun} was {verb} AI."
            check("text", (line+"\n").encode(), label, f"first_nonempty_line/{noun}/{label}")
            check("docx", docx(line), label, f"word/document.xml/p1/{noun}/{label}")
    for near in ('"This text was generated by AI."', "This text was not generated by AI.",
                 "PRIVATE ChatGPT", "This text was generated by AI. See below.", line.lower()):
        check("text", near.encode())
        check("docx", docx(near))
    check("text", b"\xef\xbb\xbf\t\r\n This text was generated by AI.\t\rPRIVATE", "generated", "first_nonempty_line/text/generated")
    check("text", b"Example\nThis text was generated by AI.")
    check("docx", docx(line, before="<w:p><w:hyperlink/></w:p>"))
    check("docx", docx(line, before="Not true: "))
    check("docx", docx(line, after=" except that it was not."))
    for codec in ("utf-16-le", "utf-16-be"):
        check("docx", docx(line, codec=codec), "edited", "word/document.xml/p1/document/edited")
    other = link.replace("rId1", "rId2").replace("document.xml", "other.xml")
    for links in ("", link.replace(" Target=", ' TargetMode="External" Target='), link+other, other+link):
        check("docx", docx(line, links=links), None)
    for kw in (dict(kind="wrong"), dict(duplicate=True), dict(understate=True)):
        check("docx", docx(line, **kw), None)
    default = f'<Default Extension="xml" ContentType="{content}"/>'
    for kind, defaults in (("", default), (content, default.replace(content, "other"))):
        check("docx", docx(line, kind=kind, defaults=defaults), "edited", "word/document.xml/p1/document/edited")
    for kind, defaults in (("", default*2), ("other", default)):
        check("docx", docx(line, kind=kind, defaults=defaults), None)
    for position in ("before", "after"):
        check("docx", docx(line, **{position: "&#xA0;"}))
    for extra, result in ((0,"unknown"), (1,None)):
        check("docx", docx("x", total=(1 << 20)+extra), result)
        # The two package parts contain four nodes and the document contains ten.
        check("docx", docx("x", after="<w:p/>"*(20000-14+extra)), result)
    check("docx", docx("a"*(1 << 20)), None)

    # A one-pixel grayscale JPEG with standard XMP inserted after JFIF.
    photo = base64.b64decode(
        "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0a"
        "HBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/wAALCAABAAEBAREA/8QAFAABAAAAAAAA"
        "AAAAAAAAAAAAAP/EABQQAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQEAAD8AP//Z")
    def jpeg(xml, padding=0, marker=225):
        data = b"http://ns.adobe.com/xap/1.0/\0"+xml
        return photo[:20]+b"\xff\xfe\0\2"*padding+struct.pack(">BBH",255,marker,len(data)+2)+data+photo[20:]

    def chunk(tag, data):
        return struct.pack(">I",len(data))+tag+data+struct.pack(">I",zlib.crc32(tag+data))
    head = b"\x89PNG\r\n\x1a\n"+chunk(b"IHDR", struct.pack(">IIBBBBB",1,1,8,0,0,0,0))
    end = chunk(b"IDAT",zlib.compress(b"\0\x80"))+chunk(b"IEND",b"")
    def png(*packets):
        return head+b"".join(chunk(b"iTXt",b"XML:com.adobe.xmp\0\0\0\0\0"+x) for x in packets)+end

    prefix = "http://cv.iptc.org/newscodes/digitalsourcetype/"
    gen, edit = "trainedAlgorithmicMedia", "compositeWithTrainedAlgorithmicMedia"
    g, e = ("iptc:DigitalSourceType/"+v for v in (gen, edit))
    def xmp(field="", attrs="", subject='r:about=""'):
        return (f'<x:xmpmeta xmlns:x="adobe:ns:meta/"><r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#" '
                f'xmlns:i="http://iptc.org/std/Iptc4xmpExt/2008-02-29/" xmlns:t="http://ns.adobe.com/xap/1.0/">'
                f'<r:Description {subject} {attrs}>{field}</r:Description></r:RDF></x:xmpmeta>').encode()
    attr = f'i:DigitalSourceType="{prefix}{gen}"'
    made = xmp(attrs=attr)
    changed = xmp(f'<i:DigitalSourceType>{prefix}{edit}</i:DigitalSourceType>')
    check("jpeg", jpeg(made), "generated", g)
    check("jpeg", jpeg(made, marker=254))
    check("png", png(changed), "edited", e)
    check("png", png(made, made), "generated", g)
    check("png", head+chunk(b"tEXt", b"Comment\0"+made)+end)
    check("png", png(xmp(f'<i:DigitalSourceType r:resource="{prefix}{gen}"/>')), "generated", g)
    for bad in (xmp('<i:DigitalSourceType r:resource="PRIVATE"/>'), xmp("<i:DigitalSourceType/>"),
                xmp(f"<i:DigitalSourceType><a>{prefix}{gen}</a></i:DigitalSourceType>"),
                xmp(attrs=attr.replace(gen, gen+"PRIVATE"))):
        check("png", png(bad))
        for packet, match in ((made,g), (changed,e)):
            check("png", png(bad, packet), "conflicting", match)
            check("png", png(packet, bad), "conflicting", match)
    nested = made.replace(b"<r:RDF", b"<a><r:RDF").replace(b"</r:RDF>", b"</r:RDF></a>")
    for pair in ((nested, changed), (changed, nested)):
        check("png", png(*pair), "edited", e)
    mixed = xmp(f'<i:DigitalSourceType r:resource="{prefix}{gen}">&#xA0;</i:DigitalSourceType>')
    check("png", png(mixed))
    check("png", png(mixed, changed), "conflicting", e)
    for pair in ((made, changed), (changed, made)):
        check("png", png(*pair), "conflicting", g, e)
    excluded = [xmp(attrs=attr, subject=s) for s in ("", 'r:about="other"', 'r:about="" r:ID="x"', 'r:about="" r:nodeID="x"')]
    excluded += [made.replace(tag, tag+b' xml:base="https://example.org/"') for tag in (b"<x:xmpmeta", b"<r:RDF", b"<r:Description")]
    for foreign in [*excluded, made.replace(b"iptc.org", b"example.org", 1), xmp(f'<nested><r:Description r:about="" {attr}/></nested>')]:
        check("png", png(foreign, changed), "edited", e)
    for tool in ("Midjourney", "Adobe Firefly", "DALL-E"):
        check("png", png(xmp(attrs=f't:CreatorTool="{tool}" i:DigitalSourceType="PRIVATE"')), "unknown", "xmp:CreatorTool/"+tool)
        for other in (tool.lower(), tool+" 1"):
            check("png", png(xmp(attrs=f't:CreatorTool="{other}"')))
    sample = jpeg(made)
    frame = sample[sample.index(b"\xff\xc0"):][:13]
    progressive = frame.replace(b"\xff\xc0", b"\xff\xc2")
    for invalid in (b"\0\0", b"\x51\0", b"\x11\4"):
        check("jpeg", sample.replace(frame, frame[:-2]+invalid), None)
    for mix in (frame+progressive, progressive+frame, progressive):
        check("jpeg", sample.replace(frame, mix), None)
    for scan in (b"", b"\xff\xda\0\x0a\2\1\0\2\0\0?\0", b"\xff\xda\0\10\1\1\0\1?\0"):
        check("jpeg", sample[:sample.index(b"\xff\xda")]+scan+sample[-3:], None)
    for bad in (jpeg(made)[:-2], jpeg(made).replace(b"\xff\xc0", b"\xff\xfe"), jpeg(made,4090)):
        check("jpeg", bad, None)
    check("jpeg", jpeg(made,4089), "generated", g)
    for bad in (png(made)[:-12], head[:8]+png(made)[len(head):], png(made)[:-12]+chunk(b"IEND", b"x")):
        check("png", bad, None)
    for depth, color, method in ((0,0,0), (8,0,1), (4,2,0)):
        header = chunk(b"IHDR", struct.pack(">IIBBBBB",1,1,depth,color,method,0,0))
        check("png", head[:8]+header+png(made)[len(head):], None)
    for bad in (png(made)[:-16]+b"BAD!"+png(made)[-12:], png(made)[:-len(end)]+end[-12:], png(b"<!DOCTYPE a><a/>")):
        check("png", bad, None)
    for extra, result in ((0,"unknown"),(1,None)):
        check("png", png(b"<a/>",b"<b/>"+b" "*((1 << 20)-8+extra)),result)
        check("png", png(b"<a/>",b"<b>"+b"<c/>"*(19998+extra)+b"</b>"),result)
        check("png", png(b"<a>"*(64+extra)+b"</a>"*(64+extra)),result)
        check("png", png(b'<a xmlns:f="'+b"x"*(256+extra)+b'"/>'),result)
        check("png", head+chunk(b"tEXt",b"x\0y")*(4093+extra)+end,result)
    check("text", b"x")
    check("text", b"x"*(16 << 20))
    for invalid in (b"", b"PRIVATE\0", b"\xff"):
        check("text", invalid, None)
    check("PRIVATE", b"x", None)
    with tempfile.TemporaryFile(dir=root) as stream:
        stream.seek(16 << 20)
        stream.write(b"xPRIVATE")
        stream.seek(0)
        result = subprocess.run([binary, "local", "generation", "text"], cwd=root, env=env, stdin=stream,
                                capture_output=True, timeout=5)
        assert result.returncode == 2 and json.loads(result.stdout) == error and stream.read() == b"PRIVATE"
    with ThreadPoolExecutor(max_workers=1) as producer, subprocess.Popen(
            [binary, "local", "generation", "text"], cwd=root, env=env, stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, bufsize=0) as p:
        try:
            write = producer.submit(p.stdin.write, b"x"*((16 << 20)+1))
            assert write.result(timeout=5) == (16 << 20)+1
            assert p.wait(timeout=5) == 2 and json.load(p.stdout) == error and not p.stderr.read()
        finally:
            if p.poll() is None:
                p.kill()


def run(check):
    with tempfile.TemporaryDirectory() as d:
        root = Path(d)
        binary = shutil.copy(Path(sys.argv[1]).absolute(), root)
        (root/"json.py").write_text("raise RuntimeError('loaded working directory')")
        private = root/"PRIVATE.py"
        private.write_text("raise RuntimeError('executed source')\nreturn 1\n")
        try:
            check(d, root, binary, private)
        except SystemExit as error:
            raise RuntimeError(f'{check.__name__} exited before completing') from error


# Copy the CLI and fixtures separately for each group. Let every workspace
# finish cleanup before reporting a failure from any of the workers.
with ThreadPoolExecutor(max_workers=3) as pool:
    checks = (check_family_pages, check_places, check_board,
              check_records, check_files, check_collection, check_mesh, check_archive,
              check_generation)
    # Keep a single list so a new check also runs in the copied CLI tests.
    if sys.argv[2:]:
        parts = {f"{i+1}/{n}": (i, n) for n in (2, 4) for i in range(n)}
        if len(sys.argv) != 3 or sys.argv[2] not in parts:
            raise SystemExit("Expected a part such as 1/2 or 1/4")
        start, step = parts[sys.argv[2]]
        checks = checks[start::step]
    if not checks:
        raise SystemExit("No checks selected")
    jobs = [pool.submit(run, check) for check in checks]
    for job in jobs:
        job.result()
print("Portable local CLI passed")

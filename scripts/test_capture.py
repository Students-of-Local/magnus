"""Offline export checks. Run with python3 -I scripts/test_capture.py."""
import csv
import hashlib
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
from unittest.mock import patch
import tempfile

from PIL import Image, ImageDraw, ImageFont

SCRIPT = Path(__file__).resolve().parents[1] / "crates/lss-cli/src/local/capture.py"


def capture(source, dest, *args, fails=False, embedded=False, env=None):
    entry = ["-c", SCRIPT.read_text()] if embedded else [SCRIPT]
    result = subprocess.run([sys.executable, "-I", *entry, source, dest, *args],
                            env=env, capture_output=True, timeout=60)
    assert not result.stderr and len(result.stdout) <= 512, result
    data = json.loads(result.stdout)
    if fails:
        assert result.returncode and data["error"] and str(source) not in data["error"], data
    else:
        assert result.returncode == 0, data
    return data


def scan(word):
    page = Image.new("RGB", (1000, 400), "white")
    ImageDraw.Draw(page).text((150, 100), word, font=ImageFont.load_default(size=96), fill="black")
    return page


def test_reading_copy(root):
    path = root / "layout.tsv"
    rows = [(1, 1, 1, "low-"), (1, 1, 2, "income"), (1, 1, 2, "scholar\u00ad"),
            (1, 1, 3, "ships"), (1, 1, 4, "available"), (1, 2, 1, "Second-"),
            (2, 2, 2, "column"), (2, 2, 2, "=test"), (2, 2, 2, "well-"), (2, 2, 2, "known"),
            (2, 2, 2, "same\u00ad"), (2, 2, 2, "line")]
    path.write_text("".join(f"5\t1\t{b}\t{p}\t{n}\t1\t0\t0\t1\t1\t90\t{w}\n"
                            for b, p, n, w in rows), encoding="utf8")
    assert runpy.run_path(str(SCRIPT))["write_words"](path) == (
        "low-income scholarships available\n\nSecond-\n\ncolumn =test well- known same\u00ad line")


def test_quoted_word(root):
    path = root / "words.tsv"
    path.write_text('1\t'*11 + '"=1+1"\n' + '2\t'*11 + '=1+1\n')
    runpy.run_path(str(SCRIPT))["write_words"](path)
    with path.open(newline="") as f:
        quoted, formula = csv.reader(f, delimiter="\t")
    assert quoted[-1] == '"=1+1"' and formula[-1] == "'=1+1"


def check_rollback(root):
    publish = runpy.run_path(str(SCRIPT))["publish"]
    work, output = root / "staged", root / "published"
    work.mkdir()
    (work / "page.png").write_bytes(b"pixels")
    link = os.link

    def interrupt(*args):
        link(*args)
        raise TimeoutError

    with patch("os.link", interrupt):
        try:
            publish(work, output)
        except TimeoutError:
            pass
    assert not output.exists()
    publish(work, output)
    assert (output / "page.png").read_bytes() == b"pixels"


def check(root):
    src, out = root / "scan.pdf", root / "book"
    scan("ORANGE").save(src, save_all=True, append_images=[scan("PLANET"), scan("")])
    original = src.read_bytes()
    capture(src, out, "--page", "3", "--pages", "2", fails=True)
    assert list(root.iterdir()) == [src] and src.read_bytes() == original
    result = capture(src, out, "--pages", "3", "--ocr", embedded=True)
    assert result["empty_ocr_pages"] == [3] and result["pages"] == 3
    words = subprocess.check_output(["pdftotext", out / "searchable.pdf", "-"]).split(b"\f")
    assert len(words) == 4 and b"ORANGE" in words[0] and b"PLANET" in words[1] and not words[2].strip()
    proof = json.loads((out / "provenance.json").read_text())
    assert proof["source_sha256"] == hashlib.sha256(original).hexdigest()
    assert [p["page"] for p in proof["pages"]] == [1, 2, 3]
    with (out / "page-1.tsv").open(newline="") as f:
        word = next(r for r in csv.DictReader(f, delimiter="\t") if r["text"] == "ORANGE")
    assert 420 < int(word["left"]) < 520 and 300 <= int(word["top"]) < 420
    assert b"PLANET" in (out / "transcript.txt").read_bytes()
    assert (out / "reading.txt").read_text().split("\f")[1].strip() == "PLANET"
    capture(src, out, fails=True)
    artifacts = {p.name for p in out.iterdir()} - {"provenance.json"}
    assert set(proof["outputs"]) == artifacts and len(artifacts) == result["files"]
    assert all(hashlib.sha256((out / f).read_bytes()).hexdigest() == h for f, h in proof["outputs"].items())
    assert src.read_bytes() == original
    retry = root / "retry"
    capture(src, retry, fails=True, env={**os.environ, "PATH": str(root)})
    assert not retry.exists()
    capture(src, retry, "--page", "3")
    assert (retry / "page-3.png").exists()
    raster, crop = root / "grid.png", root / "crop"
    grid = scan("")
    draw = ImageDraw.Draw(grid)
    draw.rectangle((100, 50, 900, 350), outline="black", width=5)
    draw.line((500, 50, 500, 350), fill="black", width=5)
    grid.save(raster)
    capture(raster, crop, "--box", "101", "125", "600", "501")
    with Image.open(crop / "page-1.png") as region:
        assert region.tobytes() == grid.crop((101, 50, 600, 201)).tobytes()
    table = root / "table"
    summary = capture(raster, table, "--table")
    assert summary["cells"] == 2 and summary["empty_table_ocr"]
    assert json.loads((table / "provenance.json").read_text())["empty_table_ocr"]
    rows = json.loads((table / "cells.json").read_text())
    assert [r["cell_in_row"] for r in rows] == [1, 2]
    cells = runpy.run_path(str(SCRIPT))["cells"]
    cells.__globals__["run"] = lambda *args, **kw: b" \t=1+1"
    cells(grid, root, "eng")
    with (root / "cells.csv").open() as f:
        assert list(csv.reader(f))[1][-1] == "'=1+1"
    draw.text((160, 130), "HELLO", font=ImageFont.load_default(size=64), fill="black")
    grid.save(raster)
    assert not capture(raster, root / "filled", "--table")["empty_table_ocr"]
    bad = root / "bad"
    for mode in ("--ocr", "--table"):
        capture(raster, bad, mode, "--lang", "eng+missing_lang", fails=True)
        assert not bad.exists()
    assert "1 to 24" in capture(src, bad, "--pages", "25", fails=True)["error"]
    assert "one page" in capture(src, bad, "--table", "--pages", "2", fails=True)["error"]
    for args in (["--page", "0"], ["--pages", "3,1"],
                 ["--lang", "../"], ["--box", "0", "2", "0", "1"], ["--page", "2"]):
        capture(raster, bad, *args, fails=True)
        assert not bad.exists()
    raster.write_bytes(b"broken")
    capture(raster, bad, fails=True)
    gray = Image.new("I;16", (2, 1))
    gray.putpixel((0, 0), 1000)
    gray.putpixel((1, 0), 60000)
    gray.save(raster)
    with raster.open("ab") as f:
        f.truncate(128 * 1024 * 1024)
    capture(raster, root / "gray")
    with Image.open(root / "gray" / "page-1.png") as page:
        assert page.convert("L").getextrema() == (4, 233)
    with raster.open("ab") as f:
        f.write(b"x")
    assert "128 MiB" in capture(raster, bad, fails=True)["error"]
    assert not bad.exists()


def check_views(root):
    from PIL import ImageOps
    source = root / "private-scan.png"
    im = Image.new("RGBA", (103, 71))
    im.putdata([(x, y, x+y, 0 if x == 0 else 255) for y in range(71) for x in range(103)])
    exif = im.getexif()
    exif[274] = 6
    im.save(source, exif=exif)
    displayed = ImageOps.exif_transpose(im)
    white = Image.new("RGB", displayed.size, "white")
    white.paste(displayed, mask=displayed.getchannel("A"))
    assert white.size == (71, 103)
    for name, bounds in {
        "letter": {"top": (0, 0, 71, 35), "upper": (0, 0, 71, 62),
                   "lower": (0, 41, 71, 103), "bottom": (0, 68, 71, 103)},
        "spread": {"left": (0, 0, 37, 103), "right": (34, 0, 71, 103)},
    }.items():
        dest = root / name
        result = capture(source, dest, "--views", name, embedded=True)
        proof = json.loads((dest / "provenance.json").read_text())
        assert str(source) not in str(proof) and "private-scan" not in str(proof)
        assert proof["source_sha256"] == hashlib.sha256(source.read_bytes()).hexdigest()
        page, = proof["pages"]
        assert page["full_pixels"] == [71, 103] and page["page"] == 1
        assert result["files"] == len(page["views"])+1 == len(proof["outputs"])
        with Image.open(dest / "page-1.png") as whole:
            assert whole.tobytes() == white.tobytes()
        expected = {}
        for side, box in bounds.items():
            upright = white.crop(box)
            expected[side] = box, 0, upright
            if name == "spread":
                expected[side+"-cw"] = box, 90, upright.transpose(Image.Transpose.ROTATE_270)
                expected[side+"-ccw"] = box, 270, upright.transpose(Image.Transpose.ROTATE_90)
        for item in page["views"]:
            file = item["file"]
            box, angle, image = expected.pop(file.removeprefix("page-1-").removesuffix(".png"))
            assert item == dict(file=file, box_px=list(box), clockwise=angle, pixels=list(image.size))
            assert proof["outputs"][file] == hashlib.sha256((dest/file).read_bytes()).hexdigest()
            with Image.open(dest/file) as actual:
                assert actual.size == image.size and actual.tobytes() == image.tobytes()
        assert not expected
        capture(source, dest, "--views", name, fails=True)
    pdf = root / "page-two"
    capture(root/"scan.pdf", pdf, "--views", "letter", "--page", "2")
    page, = json.loads((pdf/"provenance.json").read_text())["pages"]
    assert page["page"] == 2 and len(page["views"]) == 4
    with Image.open(root/"book"/"page-2.png") as expected:
        for v in page["views"]:
            assert v["file"].startswith("page-2-")
            with Image.open(pdf/v["file"]) as view:
                assert view.tobytes() == expected.crop(tuple(v["box_px"])).tobytes()
    bad = root / "invalid-views"
    capture(root/"scan.pdf", bad, "--views", "letter", "--pages", "2", fails=True)
    assert not bad.exists()
    code = runpy.run_path(str(SCRIPT))
    with tempfile.TemporaryDirectory(dir=root) as scratch, patch.object(
            Image.Image, "save", lambda _, path: path.touch()):
        try:
            code["export_views"](white, "letter", Path(scratch)/"page-1")
        except code["Failure"]:
            pass
        else:
            raise AssertionError("Accepted empty view")
    for options in (["--table"], ["--ocr"], ["--box", "1", "0", "1000", "1000"], ["--pages", "2"]):
        capture(source, bad, "--views", "letter", *options, fails=True)
        assert not bad.exists()
    for size in [(16385, 2), (4001, 4000)]:
        Image.new("1", size).save(source)
        assert "16 MP" in capture(source, bad, "--views", "spread", fails=True)["error"]
        assert not bad.exists()
    Image.new("RGB", (1, 1)).save(source)
    capture(source, root/"smallest", "--views", "spread")


def check_repair(root):
    import numpy as np
    from collections import Counter

    src, basic = root/"light.png", root/"plain"
    lines = ["Northern records archive", "Ledger number 1392", "West station shipments",
             "April second delivery", "Three boxes of apples", "Supplier Cedar Farm",
             "Seven crates of pears", "Volume eighteen page 35", "South station receipts",
             "Transfer confirmed"]
    clear = Image.new("L", (1320, 1140), 255)
    font = ImageFont.load_default(size=51)
    for i, line in enumerate(lines):
        ImageDraw.Draw(clear).text((170, 96+i*95), line, fill=0, font=font)
    expected = Counter(" ".join(lines).lower().split())

    def hits(dest):
        return sum((expected & Counter((dest/"reading.txt").read_text().lower().split())).values())

    clear.save(src)
    capture(src, basic, "--ocr")
    control = root/"control"
    capture(src, control, "--repair", "--ocr")
    assert hits(control) >= max(30, hits(basic))
    for degrees in (6, -8):
        sheet = clear.rotate(degrees, Image.Resampling.BICUBIC, expand=True, fillcolor=255)
        y, x = np.ogrid[:sheet.height, :sheet.width]
        x, y = x/sheet.width, y/sheet.height
        light = 242 - 100*(.47*x + .32*y + .3*np.sin(4*x+y) + .5*np.exp(-((x-.1)/.06)**2))
        weak = light - .16*(255-np.asarray(sheet)) + np.random.default_rng(11).normal(0, 1.4, light.shape)
        image = Image.fromarray(weak.clip(0, 255).astype("uint8"))
        ImageDraw.Draw(image).rectangle((0, 0, image.width-1, image.height-1), outline=9, width=27)
        image.save(src)
        old, new = root/f"before-{degrees}", root/f"after-{degrees}"
        capture(src, old, "--ocr")
        capture(src, new, "--repair", "--ocr", embedded=True)
        assert hits(new) >= max(28, hits(old)+12), (degrees, hits(new), hits(old))
        proof = json.loads((new/"provenance.json").read_text())
        record = proof["pages"][0]["repair"]
        assert record["deskewed"] and abs(degrees+record["correction_ccw"]) < .45
        assert (new/"page-1.png").read_bytes() == (old/"page-1.png").read_bytes()
        assert record["file"] == "page-1-repaired.png"
        for name, digest in proof["outputs"].items():
            assert hashlib.sha256((new/name).read_bytes()).hexdigest() == digest
        matrix = np.vstack((record["source_from_repaired"], [0, 0, 1]))
        w, h = record["pixels"]
        for a in (-.5, image.width-.5):
            for b in (-.5, image.height-.5):
                xx, yy, _ = np.linalg.solve(matrix, [a, b, 1])
                assert -.501 <= xx <= w-.499 and -.501 <= yy <= h-.499
        with (new/"page-1-repaired.tsv").open(newline="") as data:
            box = next(row for row in csv.DictReader(data, delimiter="\t") if row["level"] == "1")
            assert [int(box["width"]), int(box["height"])] == [w, h]
        assert b"Ledger" in subprocess.check_output(["pdftotext", new/"searchable.pdf", "-"])
        capture(src, new, "--repair", fails=True)

    # A lone dot is not a text line. Use it to check center coordinates and the crop offset.
    dot = Image.new("L", (600, 400), 236)
    ImageDraw.Draw(dot).rectangle((187, 219, 193, 225), fill=60)
    dot.save(src)
    for turn in (0, 90, 180, 270):
        out = root/f"rotated-{turn}"
        capture(src, out, "--repair", "--rotate", str(turn), "--box", "100", "250", "900", "950")
        record = json.loads((out/"provenance.json").read_text())["pages"][0]["repair"]
        assert record["clockwise"] == turn and not record["deskewed"]
        with Image.open(out/record["file"]) as im:
            assert im.mode == "L" and list(im.size) == record["pixels"]
            y, x = np.nonzero(np.asarray(im) < 128)
            marker = np.array(record["source_from_repaired"]) @ [x.mean(), y.mean(), 1]
            assert np.allclose(marker, [190, 222])

    pdf = root/"repair-pdf"
    capture(root/"scan.pdf", pdf, "--page", "2", "--pages", "2", "--repair", "--ocr")
    assert b"PLANET" in subprocess.check_output(["pdftotext", pdf/"searchable.pdf", "-"])
    proof = json.loads((pdf/"provenance.json").read_text())
    assert [p["repair"]["file"] for p in proof["pages"]] == ["page-2-repaired.png", "page-3-repaired.png"]
    assert not proof["pages"][1]["repair"]["deskewed"] and proof["empty_ocr_pages"] == [3]

    table = Image.new("L", (1000, 400), 205)
    draw = ImageDraw.Draw(table)
    draw.rectangle((100, 50, 900, 350), outline=166, width=5)
    draw.line((500, 50, 500, 350), fill=166, width=5)
    table.transpose(Image.Transpose.ROTATE_90).save(src)
    cells = root/"straight-table"
    result = capture(src, cells, "--repair", "--rotate", "90", "--table")
    assert result["cells"] == 2
    left, right = json.loads((cells/"cells.json").read_text())
    assert left["xywh_px"][0] < 120 and right["xywh_px"][0] > 490

    bad = root/"invalid-repair"
    for flags in (["--rotate", "0"], ["--repair", "--views", "spread"], ["--repair", "--rotate", "1"]):
        capture(src, bad, *flags, fails=True)
        assert not bad.exists()
    # Input fits but correcting the angle would exceed 16 MP.
    clear.rotate(5, Image.Resampling.BICUBIC, expand=True, fillcolor=255).resize((4000, 3900)).save(src)
    assert "Repaired pages" in capture(src, bad, "--repair", fails=True)["error"]
    assert not bad.exists()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        check(Path(tmp))
        check_views(Path(tmp))
        check_repair(Path(tmp))
        check_rollback(Path(tmp))
        test_quoted_word(Path(tmp))
        test_reading_copy(Path(tmp))
    print("Capture passed on synthetic pages, crops, ruled cells, invalid inputs and retry.")

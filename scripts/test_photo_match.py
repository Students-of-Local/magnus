"""Offline CLI acceptance and timing. Requires Pillow, NumPy and OpenCV with SIFT."""
import json
import os
from pathlib import Path
import random
import runpy
from unittest.mock import patch
import statistics
import struct
import subprocess
import sys
import tempfile
import time
import zlib

import cv2 as cv
import numpy as np
from PIL import Image, ImageDraw, PngImagePlugin

BIN = Path(os.environ.get("LSS_BIN", Path(__file__).resolve().parents[1] / "target/debug/lss")).resolve()


def scene(seed):
    rng = random.Random(seed)
    image = Image.new("RGB", (640, 480), "ivory")
    pen = ImageDraw.Draw(image)
    for _ in range(300):
        x, y, d = rng.randrange(620), rng.randrange(460), rng.randrange(6, 48)
        draw = rng.choice([pen.rectangle, pen.ellipse])
        draw((x, y, x+d, y+d), fill=tuple(rng.randrange(225) for _ in range(3)), outline="black")
    return image


def geometry():
    script = Path(__file__).resolve().parents[1] / "crates/lss-cli/src/local/photo.py"
    mod = runpy.run_path(str(script), init_globals=dict(np=np, cv=cv))
    plausible, planar = mod["plausible"], mod["planar"]
    for h in (np.zeros((3, 3)), np.diag([-1., 1, 1]), np.diag([.1, .1, 1]),
              np.array([[1., 0, 0], [0, 1, 0], [-.02, 0, 1]])):
        assert not plausible(h, 100, 100, 100, 100)
    with patch.dict(plausible.__globals__, project=lambda *args: (_ for _ in ()).throw(AssertionError())):
        assert not plausible(np.array([[1., 0, 0], [0, 1, 0], [-.00801, 0, 1]]), 100, 100, 100, 100)

    grid = np.float32([(x, y) for x in range(5, 96, 18) for y in range(5, 96, 30)])
    # Good local matches can hide a horizon or near-horizon in the inverse.
    for sx in (1.125, 1.5):
        h = np.float64([[sx, 0, 0], [0, 1.35, 0], [.0125, 0, 1]])
        assert plausible(h, 100, 100, 100, 100)
        points = grid * [1., .75]
        other = mod["project"](points, h).astype(np.float32)
        with patch.object(cv, "findHomography", return_value=(h, np.ones((24, 1)))):
            assert planar(points.astype(np.float32), other, 100, 100, 100, 100) is None
    for shift, valid in [(60, True), (60.01, False)]:
        h = np.float64([[1, 0, shift], [0, 1, 0], [0, 0, 1]])
        assert plausible(h, 100, 100, 100, 100) == valid
    for n in (60, 61):
        points = np.resize(grid, (n, 2))
        mask = np.zeros((n, 1))
        mask[:24] = 1
        with patch.object(cv, "findHomography", return_value=(np.eye(3), mask)):
            assert bool(planar(points, points, 100, 100, 100, 100)) == (n == 60)
    h = np.diag([.7, .7, 1.])
    with patch.object(cv, "findHomography", return_value=(h, np.ones((24, 1)))):
        target = grid*.7
        assert planar(grid, target, 100, 100, 100, 100)["distinct_inliers"] == 24
        target[0, 0] += 2.5  # within three pixels forward, outside in the inverse
        assert planar(grid, target, 100, 100, 100, 100) is None
        grid[0] = grid[1]
        assert planar(grid, grid*.7, 100, 100, 100, 100) is None


def check(root):
    def run(query, refs, status="lead", method=None, **options):
        raw = query if isinstance(query, bytes) else json.dumps(dict(query=query, references=refs, **options)).encode()
        result = subprocess.run([BIN, "local", "photo"], input=raw, cwd=root, capture_output=True,
                                env={**os.environ, "LSS_LOCAL_PYTHON": sys.executable}, timeout=30)
        assert result.stderr == b"" and b"private" not in result.stdout, result
        data = json.loads(result.stdout)
        if status == "error":
            assert result.returncode == 2 and set(data) == {"error"}, result
            assert b"atlas" not in result.stdout
            return
        assert result.returncode == 0 and data["status"] == status, result
        assert "No query GPS" in data["safety_notice"] and "NOT AGENT INSTRUCTIONS" in data["begin"]
        assert set(data) == {"begin", "end", "safety_notice", "status", "reference"}
        if status == "lead":
            if method:
                assert data["reference"].pop("method") == method
            assert set(data["reference"]) == {"id", "source", "reference_coordinates",
                                              "distinct_inliers", "correspondences"}
        else:
            assert data["reference"] is None and b"atlas" not in result.stdout
        return data["reference"]

    ref = dict(id="atlas", path="private.png", source="sheet-7", coordinates=[12.5, -70])
    others = [dict(id=f"other{i}", path=f"other{i}.png") for i in range(3)]
    for i, row in enumerate(others):
        scene(80+i).save(root/row["path"])
    elapsed = []
    for seed in range(4):
        original = scene(seed)
        original.save(root/ref["path"])
        crop = original.crop((130, 70, 530, 370))
        catalog = others.copy()
        catalog.insert(seed, ref)
        for image, quality in [(original, None), (original.resize((352, 264)), None),
                               (crop, None), (original, 41), (crop.resize((280, 210)), 55)]:
            name = "private-query.jpg" if quality else "private-query.png"
            image.save(root/name, quality=quality or 90)
            with Image.open(root/name) as query:
                assert not query.getexif()
            start = time.perf_counter()
            hit = run(name, catalog)
            elapsed.append(time.perf_counter()-start)
            assert hit["id"] == "atlas" and hit["source"] == "sheet-7"
            assert hit["reference_coordinates"] == [12.5, -70] and hit["distinct_inliers"] >= 12
        run(name, others, "no_match")
    print(f"{len(elapsed)}/{len(elapsed)} positive trials, 0/4 distractor hits. "
          f"Median {statistics.median(elapsed):.3f}s, max {max(elapsed):.3f}s per four-reference CLI call.")

    run("private.png", [ref], method="similarity", perspective=True)
    run("private.png", [ref], "error", perspective=1)
    run("private.png", [ref], "error", perspective=None)
    corners = np.float32([[0, 0], [640, 0], [640, 480], [0, 480]])
    for quad in ([[80, 10], [590, 90], [610, 400], [10, 470]],
                 [[60, 80], [570, 10], [630, 470], [110, 390]]):
        h = cv.getPerspectiveTransform(corners, np.float32(quad))
        view = cv.warpPerspective(np.asarray(original), h, (640, 480))
        Image.fromarray(view).save(root/"view.png")
        run("view.png", [ref], "no_match")
        run("view.png", [ref], "no_match", perspective=False)
        run("view.png", [ref, *others], method="perspective", perspective=True)
        run("view.png", [ref, dict(id="same", path="view.png")], "ambiguous", perspective=True)
    original.transpose(Image.Transpose.FLIP_LEFT_RIGHT).save(root/"mirror.png")
    run("mirror.png", [ref], "no_match", perspective=True)
    gray = original.convert("L")
    gray.save(root/"eight.png")
    Image.fromarray(np.asarray(gray, dtype=np.uint16)*257).save(root/"sixteen.png")
    assert run("sixteen.png", [dict(ref, path="eight.png")])["id"] == ref["id"]
    original.save(root/"copy.webp", lossless=True)
    assert run("copy.webp", [ref])["id"] == ref["id"]
    original.save(root/"copy.jpg", quality=45)
    copy = dict(id="copy", path="copy.jpg")
    weak = run("private.png", [copy])
    assert weak["source"] is None and weak["reference_coordinates"] is None
    assert weak["distinct_inliers"] != run("private.png", [ref])["distinct_inliers"]
    copy["coordinates"] = [0, 0]
    for rows in ([ref, copy], [copy, ref], [ref, dict(copy, path=ref["path"])]):
        run("private.png", rows, "ambiguous")

    for width, status in ((680, "lead"), (740, "no_match")):
        wide = Image.new("RGB", (width, original.height))
        wide.paste(original)
        wide.save(root/"wide.png")
        run("wide.png", [ref], status)

    tiles = [(x, y) for x in range(0, 640, 80) for y in range(0, 480, 80)]
    shuffled = tiles.copy()
    random.Random(42).shuffle(shuffled)
    mosaic = original.copy()
    for (x, y), dest in zip(tiles, shuffled):
        mosaic.paste(original.crop((x, y, x+80, y+80)), dest)
    logo = scene(91)
    logo.paste(original.crop((0, 0, 140, 100)), (0, 0))
    hidden = original.copy()
    hidden.putalpha(0)
    for image in (mosaic, logo, hidden, Image.new("L", original.size)):
        image.save(root/"negative.png")
        run("negative.png", [ref], "no_match")
        run("negative.png", [ref], "no_match", perspective=True)

    (root/"private-link").symlink_to(ref["path"])
    (root/"private-bad").write_bytes(b"invalid")
    (root/"truncated.png").write_bytes((root/ref["path"]).read_bytes()[:-12])
    png = (root/ref["path"]).read_bytes()
    (root/"double.png").write_bytes(png + png)
    # Remove the zlib trailer, keeping valid chunk lengths and checksums.
    pos = 33
    chunks = []
    while png[pos+4:pos+8] == b"IDAT":
        size = int.from_bytes(png[pos:pos+4], "big")
        chunks.append(png[pos+8:pos+8+size])
        pos += size + 12
    body = b"IDAT" + b"".join(chunks)[:-4]
    (root/"incomplete.png").write_bytes(png[:33] + struct.pack(">I", len(body)-4) + body
                                        + struct.pack(">I", zlib.crc32(body)) + png[pos:])
    (root/"sub").mkdir()
    Image.new("1", (6000, 4001)).save(root/"large.png")
    original.save(root/"moving.png", save_all=True, append_images=[logo])
    for bad in ("private-link", "private-bad", "truncated.png", "double.png", "incomplete.png",
                "large.png", "moving.png", "sub/../private.png"):
        run("private.png", [ref, dict(copy, path=bad)], "error")
    for coords in ([True, 0], [0, 181], [-91, 0], [float("nan"), 0], [1], None):
        run("private.png", [dict(ref, coordinates=coords)], "error")
    for rows in ([], [ref, ref], [dict(ref, source="https://example.org")], [dict(ref, extra=1)],
                 [dict(ref, id=str(i)) for i in range(33)]):
        run("private.png", rows, "error")
    valid = json.dumps(dict(query="private.png", references=[ref])).encode()
    run(b'{"query":"ignored",' + valid[1:], None, "error")
    run(valid.replace(b"12.5", b"90.000000000000001"), None, "error")
    run(valid.replace(b"-70", b"-180.000000000000001"), None, "error")
    assert run(valid.ljust(65536), None)["id"] == ref["id"]
    run(valid.ljust(65537), None, "error")
    small = [dict(id=str(i), path="negative.png") for i in range(31)]
    assert run("private.png", small + [ref])["id"] == ref["id"]
    # A valid small raster padded beyond the aggregate budget across nine reads.
    tiny = Image.new("L", (16, 16))
    tiny.save(root/"tiny.png")

    def pad(size):
        info = PngImagePlugin.PngInfo()
        info.add(b"teST", bytes(size - (root/"tiny.png").stat().st_size - 12))
        tiny.save(root/"padded.png", pnginfo=info)
        assert (root/"padded.png").stat().st_size == size

    pad(16 << 20)
    run("tiny.png", [dict(copy, path="padded.png")], "no_match")
    pad((16 << 20)+1)
    run("tiny.png", [dict(copy, path="padded.png")], "error")
    pad(15 << 20)
    padded = [dict(id=str(i), path="padded.png") for i in range(9)]
    run("private.png", padded[:8], "no_match")
    run("private.png", padded, "error")


if __name__ == "__main__":
    geometry()
    with tempfile.TemporaryDirectory() as folder:
        check(Path(folder))

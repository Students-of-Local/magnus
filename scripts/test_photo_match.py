"""Offline CLI acceptance and timing. Requires Pillow, NumPy and OpenCV with SIFT."""
import json
import os
from pathlib import Path
import random
import statistics
import subprocess
import sys
import tempfile
import time

from PIL import Image, ImageDraw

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


def check(root):
    def run(query, refs, status="lead"):
        raw = query if isinstance(query, bytes) else json.dumps(dict(query=query, references=refs)).encode()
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
        if status != "lead":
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

    (root/"private-link").symlink_to(ref["path"])
    (root/"private-bad").write_bytes(b"invalid")
    (root/"private-big").write_bytes(bytes((16 << 20)+1))
    Image.new("1", (6000, 4001)).save(root/"large.png")
    original.save(root/"moving.png", save_all=True, append_images=[logo])
    for bad in ("private-link", "private-bad", "private-big", "large.png", "moving.png", "../outside"):
        run("private.png", [ref, dict(copy, path=bad)], "error")
    for coords in ([True, 0], [0, 181], [-91, 0], [float("nan"), 0], [1], None):
        run("private.png", [dict(ref, coordinates=coords)], "error")
    for rows in ([], [ref, ref], [dict(ref, source="https://example.org")], [dict(ref, extra=1)],
                 [dict(ref, id=str(i)) for i in range(33)]):
        run("private.png", rows, "error")
    valid = json.dumps(dict(query="private.png", references=[ref])).encode()
    run(b'{"query":"ignored",' + valid[1:], None, "error")
    run(valid + b" " * 65536, None, "error")
    # A valid small raster padded beyond the aggregate budget across nine reads.
    with (root/"padded.png").open("wb") as f:
        Image.new("L", (16, 16)).save(f, "PNG")
        f.truncate(15 << 20)
    padded = [dict(id=str(i), path="padded.png") for i in range(9)]
    run("private.png", padded[:8], "no_match")
    run("private.png", padded, "error")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        check(Path(folder))

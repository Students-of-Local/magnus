"""Export PNGs, searchable scans and ruled cells from a local file."""
import argparse
import csv
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import stat
import subprocess
import sys
import tempfile
import time

MIB = 1024 * 1024
MAX_INPUT = 128 * MIB
MAX_PIXELS = 24_000_000
MAX_TOTAL = 144_000_000
SECONDS = 300
DEADLINE = time.monotonic() + SECONDS


class Failure(Exception):
    """Only messages written here can reach the caller."""


class Parser(argparse.ArgumentParser):
    def error(self, message):
        raise Failure("Invalid arguments. See --help for page, box and output options.")


def options():
    p = Parser(prog="capture", description=__doc__, allow_abbrev=False)
    p.add_argument("source", type=Path)
    p.add_argument("output", type=Path)
    p.add_argument("--page", type=int, default=1, help="first page, starting at 1")
    p.add_argument("--pages", type=int, default=1, help="consecutive page count, 1 to 24")
    p.add_argument("--box", nargs=4, type=int, default=[0, 0, 1000, 1000],
                   metavar=("LEFT", "TOP", "RIGHT", "BOTTOM"))
    p.add_argument("--views", choices=("letter", "spread"),
                   help="Add overlapping letter sections or upright and rotated halves of one page")
    p.add_argument("--repair", action="store_true", help="Also export a deskewed, evenly lit reading copy")
    p.add_argument("--rotate", type=int, choices=[0, 90, 180, 270], help="Clockwise turn before repair")
    p.add_argument("--ocr", action="store_true")
    p.add_argument("--table", action="store_true")
    p.add_argument("--lang", default="eng")
    a = p.parse_args()
    if not (1 <= a.page <= 1_000_000 and 1 <= a.pages <= 24):
        raise Failure("Choose a positive start page up to 1000000 and a count from 1 to 24.")
    if (a.rotate is not None and not a.repair) or (a.repair and a.views):
        raise Failure("Use --rotate with --repair. Choose either --repair or --views.")
    if a.views and (a.pages != 1 or a.ocr or a.table or a.box != [0, 0, 1000, 1000]):
        raise Failure("Use views with one full page and without OCR or table extraction.")
    if a.table and a.pages != 1:
        raise Failure("Choose one page per table.")
    if len(a.lang) > 64 or not re.fullmatch(r"[a-zA-Z0-9_]+(?:\+[a-zA-Z0-9_]+)*", a.lang):
        raise Failure("Use installed language codes such as eng or eng+fra.")
    left, top, right, bottom = a.box
    if not (0 <= left < right <= 1000 and 0 <= top < bottom <= 1000):
        raise Failure("Choose a nonempty box with coordinates from 0 to 1000.")
    a.output = a.output.absolute()
    if os.path.lexists(a.output):
        raise Failure("Choose a new output directory.")
    return a


def run(tool, *args, data=b""):
    try:
        with tempfile.TemporaryFile() as stdout:
            subprocess.run([tool, *args], input=data, stdout=stdout, stderr=subprocess.DEVNULL,
                           timeout=min(60, DEADLINE - time.monotonic()), check=True)
            if stdout.tell() > MIB:
                raise Failure("Tool output exceeds 1 MiB.")
            stdout.seek(0)
            return stdout.read(MIB)
    except FileNotFoundError:
        raise Failure(f"Install {tool} on PATH.")
    except subprocess.CalledProcessError:
        raise Failure(f"{tool} failed. Check the file, page range and installed language.")
    except subprocess.TimeoutExpired:
        raise Failure(f"{tool} timed out.")


def sha(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def snapshot(source, path):
    info = source.lstat()
    if not stat.S_ISREG(info.st_mode) or not 0 < info.st_size <= MAX_INPUT:
        raise Failure("Choose a regular file of 1 byte to 128 MiB without symlinks.")
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
    with os.fdopen(os.open(source, flags | getattr(os, "O_BINARY", 0)), "rb") as f:
        if not os.path.samestat(info, os.fstat(f.fileno())):
            raise Failure("Input changed.")
        data = f.read(info.st_size + 1)
    if len(data) != info.st_size:
        raise Failure("Input changed.")
    path.write_bytes(data)
    return hashlib.sha256(data).hexdigest(), data.startswith(b"%PDF-"), info


def spreadsheet(text):
    return "'" + text if text.lstrip().startswith(("=", "+", "-", "@")) else text


def write_words(path):
    # Keep the raw OCR alongside a reading copy. Paragraph IDs restart at block boundaries.
    reading, paragraph, previous_line = [], None, None
    lines = path.read_text(encoding="utf8").splitlines()
    with path.open("w", newline="", encoding="utf8") as f:
        writer = csv.writer(f, delimiter="\t")
        for line in lines:
            fields = line.split("\t", 11)
            if len(fields) != 12:
                raise Failure("Malformed OCR word coordinates.")
            writer.writerow([*fields[:-1], spreadsheet(fields[-1])])
            word = fields[-1].strip()
            if fields[0] != "5" or not word:
                continue
            group, number = fields[1:4], fields[4]
            if reading:
                if group != paragraph:
                    reading.append("\n\n")
                elif number != previous_line and reading[-1].endswith(("-", "\u00ad")):
                    # Only a discretionary hyphen can safely disappear.
                    reading[-1] = reading[-1].removesuffix("\u00ad")
                else:
                    reading.append(" ")
            reading.append(word)
            paragraph, previous_line = group, number
    return "".join(reading)


def cells(image, dest, lang):
    import cv2 as cv
    import numpy as np

    cv.setNumThreads(2)
    gray = np.asarray(image.convert("L"))
    h, w = gray.shape
    ink = cv.threshold(gray, 160, 255, cv.THRESH_BINARY_INV)[1]
    grid = np.zeros_like(ink)
    for size in [(max(30, w // 18), 1), (1, max(30, h // 35))]:
        grid |= cv.morphologyEx(ink, cv.MORPH_OPEN, cv.getStructuringElement(cv.MORPH_RECT, size))
    grid = cv.dilate(grid, np.ones((3, 3), np.uint8))
    contours, tree = cv.findContours(grid, cv.RETR_TREE, cv.CHAIN_APPROX_SIMPLE)
    slots = []
    for i, contour in enumerate(contours):
        x, y, width, height = cv.boundingRect(contour)
        if tree[0, i, 3] < 0 or width < max(7, .035 * w) or height < max(7, .009 * h):
            continue
        if cv.contourArea(contour) >= .95 * width * height:
            slots.append([x, y, width, height])
            if len(slots) > 150:
                raise Failure("More than 150 cells. Choose a smaller box.")
    rows = []
    for slot in sorted(slots, key=lambda s: s[1]):
        if not rows or slot[1] - rows[-1][0][1] > max(5, h // 300):
            rows.append([])
        rows[-1].append(slot)
    records = []
    with (dest / "cells.csv").open("x", encoding="utf8", newline="") as stream:
        writer = csv.writer(stream)
        writer.writerow(["row", "cell_in_row", "x", "y", "width", "height", "text"])
        for i, row in enumerate(rows, 1):
            for j, box in enumerate(sorted(row), 1):
                x, y, width, height = box
                crop = gray[y + 3:y + height - 3, x + 3:x + width - 3]
                padded = cv.copyMakeBorder(crop, 12, 12, 12, 12, cv.BORDER_CONSTANT, value=255)
                png = cv.imencode(".png", padded)[1].tobytes()
                raw = run("tesseract", "stdin", "stdout", "--psm", "6", "-l", lang, data=png)
                text = " ".join(raw.decode().split())
                records.append(dict(row=i, cell_in_row=j, xywh_px=box, text=text))
                writer.writerow([i, j, *box, spreadsheet(text)])
    (dest / "cells.json").write_text(json.dumps(records, indent=2) + "\n")
    return len(records), bool(records) and not any(r["text"] for r in records)


def sections(mode, w, h):
    # Half-open pixel bounds on the displayed page. Round outward at cut lines.
    if mode == "letter":
        third, body = (h+2)//3, (3*h+4)//5
        yield "top", (0, 0, w, third), 0
        yield "upper", (0, 0, w, body), 0
        yield "lower", (0, h-body, w, h), 0
        yield "bottom", (0, h-third, w, h), 0
    else:
        half = (51*w+99)//100
        for side, box in (("left", (0, 0, half, h)), ("right", (w-half, 0, w, h))):
            yield side, box, 0
            yield side+"-cw", box, 90
            yield side+"-ccw", box, 270


def export_views(image, mode, stem):
    views = []
    for name, box, degrees in sections(mode, *image.size):
        cropped = image.crop(box)
        if degrees:
            # Pillow's positive rotations run counterclockwise.
            cropped = cropped.rotate(-degrees, expand=True)
        target = stem.with_name(f"{stem.name}-{name}.png")
        cropped.save(target)
        if not 0 < target.stat().st_size <= 8 * MIB:
            raise Failure("A page view is empty or exceeds 8 MiB. Use a smaller scan or a single box.")
        views.append(dict(file=target.name, box_px=box, clockwise=degrees, pixels=cropped.size))
    return views


def slope(gray):
    """Measure horizontal text bands. Weak or isolated peaks do not justify rotating."""
    import numpy as np

    h, w = gray.shape
    if min(w, h) < 96:
        return 0.
    core = gray[h//12:-h//12, w//12:-w//12]
    y, x = np.nonzero(core < 160)
    if not core.size * .003 < x.size < core.size * .32 or np.ptp(x) < w/4 or np.ptp(y) < h/5:
        return 0.
    stride = (len(x)+29999)//30000
    x, y = x[::stride], y[::stride]

    def profile(angle):
        # Project foreground pixel centers on the axis perpendicular to the text.
        rad = np.deg2rad(angle)
        rows = np.rint(y*np.cos(rad) - x*np.sin(rad)).astype(int)
        counts = np.bincount(rows-rows.min())
        return np.convolve(counts, [1., 2., 1.])

    def score(angle):
        density = profile(angle)
        return density @ density

    grid = np.arange(-12, 12.25, .5)
    scores = [score(a) for a in grid]
    best = grid[np.argmax(scores)]
    best = max((best+i/10 for i in range(-4, 5) if abs(best+i/10) <= 12), key=score)
    density = profile(best)
    bands = density > density.max() * .35
    if (abs(best) < .3 or score(best) < max(score(0)*1.04, np.median(scores)*1.15)
            or np.count_nonzero(bands & ~np.roll(bands, 1)) < 3):
        return 0.
    return round(float(best), 1)


def repair(image, box, clockwise, remaining):
    """Lift dark ink off uneven paper and resample only once, with an inverse map."""
    import cv2 as cv
    import numpy as np
    from PIL import Image

    cv.setNumThreads(2)
    gray = np.asarray(image.convert("L"))
    h, w = gray.shape
    scale = min(1., 960/max(w, h))
    size = max(1, round(w*scale)), max(1, round(h*scale))
    small = cv.resize(gray, size, interpolation=cv.INTER_AREA)
    # Estimate the paper locally, so a dark gutter needn't set contrast for the page.
    paper = cv.morphologyEx(small, cv.MORPH_CLOSE, np.ones((25, 25), np.uint8))
    paper = cv.GaussianBlur(paper, (11, 11), 0)
    ink = cv.subtract(paper, small)
    dy, dx = small.shape[0]//12, small.shape[1]//12
    peak = np.percentile(ink[dy:small.shape[0]-dy, dx:small.shape[1]-dx], 99.5)
    gain = min(7., 235/max(1, peak))
    lut = np.clip(255 - (np.arange(256)-2)*gain, 0, 255).astype("uint8")
    angle = slope(np.rot90(cv.LUT(ink, lut), -(clockwise//90)))
    transform = cv.getRotationMatrix2D(((w-1)/2, (h-1)/2), angle-clockwise, 1.)
    width, height = map(int, np.ceil(abs(transform[:, :2]) @ [w, h] - 1e-8))
    if width * height > min(16_000_000, remaining) or max(width, height) > 16384:
        raise Failure("Repaired pages exceed the pixel limit. Choose fewer pages or a smaller box.")
    transform[:, 2] += [(width-w)/2, (height-h)/2]
    inverse = cv.invertAffineTransform(transform)
    inverse[:, 2] += box[:2]
    background = cv.resize(paper, (w, h), interpolation=cv.INTER_LINEAR)
    enhanced = cv.LUT(cv.subtract(background, gray), lut)
    fixed = cv.warpAffine(enhanced, transform, (width, height), borderValue=255)
    return Image.fromarray(fixed), dict(clockwise=clockwise, correction_ccw=angle,
                                        deskewed=bool(angle), pixels=[width, height],
                                        source_from_repaired=inverse.tolist())


def export(a, work):
    from PIL import Image, ImageOps

    src, dest = work / "source", work / "pages"
    dest.mkdir()
    digest, pdf, info = snapshot(a.source, src)
    if not pdf and (a.page != 1 or a.pages != 1):
        raise Failure("Use page 1 alone for a raster image.")
    if a.ocr or a.table:
        # Mixed-language OCR can succeed with a missing model. Load each on a blank PGM first.
        for code in sorted(set(a.lang.split("+"))):
            run("tesseract", "stdin", "stdout", "-l", code, "--psm", "6",
                data=b"P5\n32 32\n255\n" + b"\xff" * 1024)
    report = dict(source_sha256=digest, box_1000=a.box, pages=[], lang=a.lang,
                  notice="Check machine text, omissions and cell positions against the scan.")
    texts, parts, empty, reading = [], [], [], []
    total = 0
    for n in range(a.page, a.page + a.pages):
        if pdf:
            run("pdftoppm", "-cropbox", "-singlefile", "-scale-to", "3000", "-f", str(n),
                "-l", str(n), "-png", src, work / str(n))
        page = work / f"{n}.png" if pdf else src
        with Image.open(page, formats=["PNG", "JPEG", "TIFF", "BMP"]) as im:
            pixels = im.width * im.height
            total += pixels
            if pixels > MAX_PIXELS or total > MAX_TOTAL or getattr(im, "is_animated", False):
                raise Failure("Use a single frame up to 24 MP and at most 144 MP per export.")
            if (a.views or a.repair) and (pixels > 16_000_000 or max(im.size) > 16384):
                raise Failure("For views or repair, use at most 16 MP and 16384 pixels per side.")
            view = ImageOps.exif_transpose(im)
            if im.mode.startswith("I;16") or (im.mode == "I" and im.format == "PNG"):
                if "transparency" in im.info:
                    raise Failure("Flatten transparency in 16-bit scans before export.")
                view = view.convert("I").point(lambda value: value * (1 / 257) + 0.5)
            elif im.mode in ("I", "F"):
                raise Failure("Convert signed or floating point scans to unsigned 8 or 16 bit first.")
            rgb = view.convert("RGBA")
        if pdf:
            page.unlink()
        w, h = rgb.size
        left, top, right, bottom = a.box
        box = [left * w // 1000, top * h // 1000, (right * w + 999) // 1000, (bottom * h + 999) // 1000]
        region = rgb.crop(box)
        image = Image.new("RGB", region.size, "white")
        image.paste(region, mask=region.getchannel("A"))
        stem = dest / f"page-{n}"
        image.save(stem.with_suffix(".png"))
        report["pages"].append(dict(page=n, full_pixels=[w, h], box_px=box, pixels=image.size))
        if a.views:
            report["pages"][-1]["views"] = export_views(image, a.views, stem)
        if a.repair:
            image, detail = repair(image, box, a.rotate or 0, MAX_TOTAL-total)
            total += image.width * image.height
            stem = dest / f"page-{n}-repaired"
            image.save(stem.with_suffix(".png"))
            report["pages"][-1]["repair"] = dict(file=stem.with_suffix(".png").name, **detail)
        if a.table:
            report["detected_cells"], report["empty_table_ocr"] = cells(image, dest, a.lang)
        if a.ocr:
            run("tesseract", stem.with_suffix(".png"), stem, "--dpi", "300", "-l", a.lang,
                "txt", "tsv", "pdf")
            tsv = stem.with_suffix(".tsv")
            if tsv.stat().st_size > 8 * MIB or stem.with_suffix(".txt").stat().st_size > MIB:
                raise Failure("Too much text. Choose a smaller box.")
            reading.append(write_words(tsv))
            parts.append(stem.with_suffix(".pdf"))
            texts.append(stem.with_suffix(".txt").read_text(encoding="utf8"))
            if not texts[-1].strip():
                empty.append(n)
        if sum(f.stat().st_size for f in dest.iterdir()) > 512 * MIB:
            raise Failure("Export exceeds 512 MiB. Choose fewer pages.")
    if a.ocr:
        run("pdfunite", *parts, dest / "searchable.pdf")
        metadata = run("pdfinfo", dest / "searchable.pdf")
        if not re.search(rb"^Pages:\s+" + str(a.pages).encode() + rb"\s*$", metadata, re.M):
            raise Failure("Searchable PDF page count mismatch.")
        (dest / "transcript.txt").write_text("\n\f\n".join(texts), encoding="utf8")
        (dest / "reading.txt").write_text("\n\f\n".join(reading), encoding="utf8")
        report["empty_ocr_pages"] = empty
    now = a.source.lstat()
    if not os.path.samestat(now, info) or now.st_mtime_ns != info.st_mtime_ns or now.st_size != info.st_size:
        raise Failure("Input changed during export.")
    files = sorted(dest.iterdir())
    if a.repair and any(not f.stat().st_size for f in dest.glob("*.png")):
        raise Failure("A scan image could not be saved.")
    report["outputs"] = {f.name: sha(f) for f in files}
    (dest / "provenance.json").write_text(json.dumps(report, indent=2) + "\n")
    if sum(f.stat().st_size for f in dest.iterdir()) > 512 * MIB:
        raise Failure("Export exceeds 512 MiB. Choose fewer pages.")
    if time.monotonic() >= DEADLINE:
        timeout()
    if hasattr(signal, "SIGALRM"):
        signal.alarm(0)  # Finish the bounded publication without interrupting mkdir or rollback.
    publish(dest, a.output)
    return dict(pages=a.pages, cells=report.get("detected_cells"), files=len(files),
                empty_ocr_pages=empty, empty_table_ocr=report.get("empty_table_ocr", False))


def publish(dest, output):
    # Reserve a new name exclusively, even if another writer just created an empty directory.
    output.mkdir(mode=0o700)
    linked = []
    try:
        for source in dest.iterdir():
            path = output / source.name
            linked.append(path)
            os.link(source, path)
    except BaseException:
        for path in linked:
            if path.exists() and path.samefile(dest / path.name):
                path.unlink()
        output.rmdir()
        raise


def timeout(*_):
    raise Failure("Export exceeded 300 seconds.")


def main():
    a = options()
    os.umask(0o077)
    os.environ.update(OMP_THREAD_LIMIT="1", OPENBLAS_NUM_THREADS="1", LC_ALL="C")
    if sys.platform == "linux":
        import resource
        for key, limit in [(resource.RLIMIT_AS, 2048 * MIB), (resource.RLIMIT_FSIZE, 512 * MIB)]:
            soft, hard = resource.getrlimit(key)
            if soft == resource.RLIM_INFINITY or soft > limit:
                resource.setrlimit(key, (limit, hard))
    if hasattr(signal, "SIGALRM"):
        signal.signal(signal.SIGALRM, timeout)
        signal.alarm(SECONDS)
    with tempfile.TemporaryDirectory(dir=a.output.parent) as tmp:
        return export(a, Path(tmp))


if __name__ == "__main__":
    with open(os.devnull, "wb") as quiet:
        os.dup2(quiet.fileno(), 2)
    try:
        print(json.dumps(main()))
    except Exception as e:
        message = "Check the input format, page range, output parent and free space."
        if isinstance(e, ImportError):
            message = "Install Pillow and, for tables, NumPy and OpenCV."
        if isinstance(e, Failure):
            message = str(e)
        print(json.dumps(dict(error=message)))
        sys.exit(1)

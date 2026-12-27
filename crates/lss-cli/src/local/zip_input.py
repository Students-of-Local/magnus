"""Bounded in-memory ZIP directory and member reads. Shared by two embedded CLIs."""
import io
import struct
import zipfile
import zlib

CAP = 32 * 1024**2


def require(ok):
    if not ok:
        raise ValueError


def directory(raw):
    # Limit the central directory before ZipFile constructs any member objects.
    pos = raw.rfind(b"PK\x05\x06", -65557)
    require(pos >= 0)
    disk, start, here, count, size, offset, comment = struct.unpack_from("<4H2IH", raw, pos+4)
    require(pos+22+comment == len(raw) and disk == start == 0 and 0 < here == count <= 4096)
    require(offset+size == pos and size <= 1024**2 and raw[pos-20:pos-16] != b"PK\x06\x07")
    # ZipFile reads by byte length even when the declared count is too small.
    at = offset
    for _ in range(count):
        require(at+46 <= pos and raw[at:at+4] == b"PK\x01\x02")
        n, extra, note, disk = struct.unpack_from("<4H", raw, at+28)
        require(disk == 0)
        at += 46+n+extra+note
    require(at == pos)
    with zipfile.ZipFile(io.BytesIO(raw)) as archive:
        files = archive.infolist()
    require(len(files) == count)
    offsets = sorted({f.header_offset for f in files})
    require(len(offsets) == count and offsets[0] >= 0 and offsets[-1] < offset)
    bounds = dict(zip(offsets, offsets[1:]+[offset]))
    for entry in files:
        name = entry.orig_filename
        require(name == entry.filename and "\\" not in name and not name.startswith("/"))
        require(not {"", ".", ".."}.intersection(name.removesuffix("/").split("/")))
    return files, bounds


def standard_extra(data):
    at = 0
    while at < len(data):
        key, length = struct.unpack_from("<HH", data, at)
        at += length+4
        require(at <= len(data) and key not in (1, 0x7075))


def payload(raw, item, stop, *, strict=False):
    # Check the local header even for a name-only result. Do not open the member.
    at = item.header_offset
    magic, flags, method, crc, packed, size, n, extra = struct.unpack_from("<4s2xHH4xIIIHH", raw, at)
    require(magic == b"PK\x03\x04" and flags == item.flag_bits and method == item.compress_type)
    require(item.volume == 0 and not flags & ~0x80e)
    require(method in (zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED))
    require(method != zipfile.ZIP_STORED or item.file_size == item.compress_size)
    expected = item.CRC, item.compress_size, item.file_size
    require(all(a == b or flags & 8 and not a for a, b in zip((crc, packed, size), expected)))
    name = raw[at+30:at+30+n].decode("utf-8" if flags & 0x800 else "cp437")
    require(name == item.filename)
    first = at+30+n+extra
    last = first+item.compress_size
    desc = b""
    if flags & 8:
        desc = struct.pack("<III", *expected)
        if raw[last:last+12] != desc:
            desc = b"PK\x07\x08" + desc
        require(last+len(desc) <= stop and raw[last:last+len(desc)] == desc)
    require(last <= stop)
    if strict:
        require(item.is_dir() or not item.external_attr & 0x10)
        require(item.create_system not in (0, 10) or not item.external_attr & 0x408)
        standard_extra(raw[first-extra:first])
        standard_extra(item.extra)
        require(last+len(desc) == stop)
    return memoryview(raw)[first:last]


def expanded(data, item):
    require(item.file_size <= CAP)
    if item.compress_type == zipfile.ZIP_DEFLATED:
        decoder = zlib.decompressobj(-15)
        data = decoder.decompress(data, item.file_size+1)
        require(decoder.eof and not decoder.unused_data)
    require(len(data) == item.file_size and zlib.crc32(data) == item.CRC)
    return bytes(data)

"""Inventory references as data. Never resolve hosts or open URLs."""
import ipaddress
from urllib.parse import urlsplit


def link_options(parser):
    parser.add_argument("--links", action="store_true",
                        help="group standalone HTTP(S) links in JSON, JSONL or text without visiting them")
    parser.add_argument("--include-query", action="store_true",
                        help="retain query strings and fragments in --links output (may contain secrets)")


def controls(value):
    return any(unicodedata.category(c) in ("Cc", "Cf") for c in value)


def link_host(url):
    if (len(url) > 4096 or len(url.encode()) > 4096 or controls(url)
            or re.search(r'[\s\\<>"\x60]|%(?![a-fA-F0-9]{2})', url)):
        return None
    # Check authority syntax before urlsplit can normalize or discard characters.
    match = re.match(r"https?://([^/?#]+)", url, re.I | re.ASCII)
    if not match or not match[1].isascii() or len(match[1]) > 260:
        return None
    authority = re.fullmatch(r"(\[[0-9a-fA-F:.]+\]|[a-zA-Z0-9.-]+)(?::[0-9]{1,5})?", match[1])
    if not authority:
        return None
    try:
        parts = urlsplit(url)
        host = parts.hostname
        if not host or parts.port == 0:
            return None
        if authority[1].startswith("["):
            ipaddress.IPv6Address(host)
        elif re.fullmatch(r"[0-9.]+", host):
            ipaddress.IPv4Address(host.removesuffix("."))
        elif len(host.removesuffix(".")) > 253 or any(
                not re.fullmatch(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?", label)
                for label in host.removesuffix(".").split(".")):
            return None
        return host
    except ValueError:
        return None


def inventory(source, args):
    require(args.format in ("json", "jsonl", "text") and not (args.rows or args.field or args.dedupe)
            and args.expect is None, "Use --links alone with JSON, JSONL or text.")
    groups = {}
    accepted = pointer_bytes = 0
    skipped = dict(query_or_fragment=0, invalid_or_mixed=0, private_location=0)
    scheme = re.compile(r"https?:", re.I | re.ASCII)
    text = args.format == "text"

    def visit(value, path, line, private=False):
        nonlocal accepted, pointer_bytes
        require(len(path) <= 64, "Catalog nesting exceeds 64 levels.")
        if isinstance(value, (dict, list)):
            entries = value.items() if isinstance(value, dict) else enumerate(value)
            for key, child in entries:
                key = str(key)
                path.append(key)
                visit(child, path, line, private or "?" in key or "#" in key
                      or scheme.search(key) is not None or controls(key))
                path.pop()
            return
        if not isinstance(value, str) or (not text and not scheme.search(value)):
            return
        url = value.strip(" ")
        if not url:
            return
        if not args.include_query and ("?" in url or "#" in url):
            skipped["query_or_fragment"] += 1
            return
        host = link_host(url)
        if not host:
            skipped["invalid_or_mixed"] += 1
            return
        if private:
            skipped["private_location"] += 1
            return
        require(sum(map(len, path)) <= 4096, "Catalog location too long.")
        pointer = "".join("/" + key.replace("~", "~0").replace("/", "~1") for key in path)
        size = len(pointer.encode())
        pointer_bytes += size
        accepted += 1
        require(size <= 4096 and pointer_bytes <= 2 * MIB and accepted <= 10_000,
                "Split the catalog into smaller batches.")
        location = {} if text else {"pointer": pointer}
        if line is not None:
            location["line"] = line
        group = groups.setdefault(url, dict(url=url, host=host, count=0, occurrences=[]))
        group["occurrences"].append(location)
        group["count"] += 1

    if text:
        for i, raw in enumerate(source.lines(bom=False), 1):
            source.size = 0
            visit(raw.removesuffix("\r\n").removesuffix("\n"), [], i)
    else:
        for i, doc in enumerate(source.records(args), 1):
            roots = doc if isinstance(doc, list) else (doc,)
            source.partial |= any(isinstance(v, dict) and v.get("partial") is True for v in roots)
            visit(doc, [], i if args.format == "jsonl" else None)
    require(accepted, "No eligible links. Check the format and link privacy options.")
    source.partial |= any(skipped.values())
    return groups.values(), accepted, skipped

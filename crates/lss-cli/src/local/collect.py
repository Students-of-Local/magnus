def projection(record, fields):
    require(isinstance(record, dict), "Each record must be an object.")
    if fields:
        # Bound repeated projections of the same large value before joining them.
        parts = []
        size = 0
        for key, path in sorted(fields.items()):
            part = encode(key) + b":" + encode(select(record, path))
            size += len(part)
            require(size <= 4 * MIB, "Projected record too large.")
            parts.append(part)
        data = b"{" + b",".join(parts) + b"}"
    else:
        data = encode(record)
    require(len(data) <= 4 * MIB, "Projected record too large.")
    return data


def write(args, out):
    source = Input()
    digest = hashlib.sha256()
    seen = set()
    count = written = size = 0
    meta = dict(source=args.source, license_claim=args.license, untrusted_source=True, safety_notice=NOTICE)
    extra = {}
    if getattr(args, "links", False):
        records, accepted, skipped = inventory(source, args)
        extra = dict(skipped=sum(skipped.values()), skipped_by_reason=skipped)
    else:
        require(args.format != "text" and not getattr(args, "include_query", False),
                "Use --links for text or --include-query.")
        records = source.records(args)
    for count, record in enumerate(records, 1):
        require(count <= 1_000_000, "Split the input into smaller batches.")
        data = projection(record, args.field)
        key = hashlib.sha256(data).digest()
        if args.dedupe:
            if key in seen:
                continue
            seen.add(key)
        meta.update(record=count, sha256=key.hex())
        line = encode(meta)[:-1] + b',"data":' + data + b"}\n"
        size += len(line)
        require(size <= 2048 * MIB, "Output too large. Split the source.")
        out.write(line)
        digest.update(line)
        written += 1
    require(count and args.expect in (None, count), "Empty input or unexpected record count.")
    if extra:
        count = accepted
    return dict(**extra, read=count, written=written, duplicates_removed=count - written, partial=source.partial,
                input_sha256=source.digest.hexdigest(), output_sha256=digest.hexdigest(), safety_notice=NOTICE)


def collect(args):
    require(os.name == "posix", "Collection requires a private Unix directory.")
    require(sys.version_info >= (3, 11), "Collection requires Python 3.11 or newer.")
    require(os.get_blocking(sys.stdin.fileno()), "Supply a blocking input stream.")
    parent, name = os.path.split(args.output)
    directory = os.open(parent or ".", os.O_DIRECTORY | os.O_RDONLY | os.O_NOFOLLOW)
    try:
        mode = os.fstat(directory)
        require(mode.st_uid == os.getuid() and not mode.st_mode & 0o077, "Use a private directory with mode 0700.")
        temp = ".collect-" + secrets.token_hex(16)
        fd = os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600, dir_fd=directory)
        try:
            with os.fdopen(fd, "wb") as out:
                receipt = write(args, out)
                out.flush()
                os.fsync(out.fileno())
            os.link(temp, name, src_dir_fd=directory, dst_dir_fd=directory, follow_symlinks=False)
            return receipt
        finally:
            os.unlink(temp, dir_fd=directory)
    finally:
        os.close(directory)

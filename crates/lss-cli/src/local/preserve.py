"""Keep exact copies in a dedicated private Unix directory. No network or eviction."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
import re
import secrets
import stat
import sys

MIB = 1024 * 1024
MAX_BYTES = 16384 * MIB
LIMIT = 10_000
DIGEST = r"[a-f0-9]{64}"


class Refused(Exception):
    pass


def require(ok, message):
    if not ok:
        raise Refused(message)


class Parser(argparse.ArgumentParser):
    def error(self, message):
        raise Refused("Check preserve arguments with --help.")


def options(argv):
    p = Parser(description=__doc__, allow_abbrev=False)
    p.add_argument("directory", help="existing private directory (0700)")
    p.add_argument("operation", choices=["status", "plan", "save", "verify"])
    p.add_argument("subject", nargs="?", help="regular file for plan/save, SHA256 for verify")
    p.add_argument("--sha256", help="require this lowercase digest for plan/save")
    for name in ("budget", "reserve"):
        p.add_argument("--" + name + "-mib", type=int, default=1024, help="positive MiB, default 1024")
    a = p.parse_args(argv)
    require((a.subject is None) == (a.operation == "status") and
            (a.sha256 is None or a.operation in ("plan", "save")) and
            min(a.budget_mib, a.reserve_mib) > 0 and max(a.budget_mib, a.reserve_mib) <= 2**32,
            "Check preserve arguments and positive MiB limits.")
    pin = a.subject if a.operation == "verify" else a.sha256
    require(pin is None or re.fullmatch(DIGEST, pin), "Expected a lowercase SHA256 digest.")
    return a


def available(root):
    fs = os.fstatvfs(root)
    return max(0, fs.f_bavail * fs.f_frsize)


def inventory(root):
    objects = {}
    with os.scandir(root) as entries:
        for entry in entries:
            info = entry.stat(follow_symlinks=False)
            require(len(objects) < LIMIT and re.fullmatch(DIGEST + r"\.blob", entry.name)
                    and stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and info.st_uid == os.getuid()
                    and stat.S_IMODE(info.st_mode) == 0o600 and 0 < info.st_size <= MAX_BYTES,
                    "Inspect the store for unexpected entries, permissions or an interrupted save.")
            objects[entry.name] = info
    return objects


def stamp(info):
    return info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns


def scan(path, info, root=None, output=None, reserve=0):
    changed = "File changed during verification."
    digest = hashlib.sha256()
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=root)
    with os.fdopen(fd, "rb") as stream:
        require(stamp(info) == stamp(os.fstat(fd)), changed)
        left = info.st_size
        while left:
            chunk = stream.read(min(MIB, left))
            require(chunk, changed)
            digest.update(chunk)
            if output:
                require(available(output.fileno()) >= reserve + left, "Insufficient free space.")
                output.write(chunk)
            left -= len(chunk)
        require(not stream.read(1) and stamp(info) == stamp(os.fstat(fd))
                == stamp(os.stat(path, dir_fd=root, follow_symlinks=False)), changed)
    return digest.hexdigest()


def publish(root, args, info, name, reserve):
    temp = ".saving-" + secrets.token_hex(16)
    fd = os.open(temp, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600, dir_fd=root)
    try:
        with os.fdopen(fd, "wb") as output:
            os.fchmod(fd, 0o600)
            digest = scan(args.subject, info, output=output, reserve=reserve)
            require(name == digest + ".blob", "Source changed before publication.")
            output.flush()
            os.fsync(fd)
        require(available(root) >= reserve, "Insufficient free space.")
        os.link(temp, name, src_dir_fd=root, dst_dir_fd=root, follow_symlinks=False)
    finally:
        os.unlink(temp, dir_fd=root)


def locked(root, args):
    import fcntl
    directory = os.fstat(root)
    require(directory.st_uid == os.getuid() and stat.S_IMODE(directory.st_mode) == 0o700,
            "Use a private store owned by you with mode 0700.")
    fcntl.flock(root, fcntl.LOCK_EX | fcntl.LOCK_NB)
    objects = inventory(root)
    used = sum(obj.st_size for obj in objects.values())
    budget, reserve = args.budget_mib * MIB, args.reserve_mib * MIB
    report = dict(objects=len(objects), stored_bytes=used, available_bytes=available(root),
                  budget_bytes=budget, reserve_bytes=reserve, operation=args.operation)
    if args.operation == "status":
        return report
    if args.operation == "verify":
        digest = args.subject
        require(digest + ".blob" in objects, "Object missing.")
    else:
        info = os.lstat(args.subject)
        require(stat.S_ISREG(info.st_mode) and 0 < info.st_size <= MAX_BYTES,
                "Choose a regular file of 1 byte to 16 GiB.")
        require(not any(os.path.samestat(info, obj) for obj in objects.values()),
                "Select an independent source outside the store.")
        digest = scan(args.subject, info)
        require(args.sha256 is None or args.sha256 == digest, "Source digest mismatch.")
    name = digest + ".blob"
    existing = name in objects
    if existing:
        info = objects[name]
        require(scan(name, info, root) == digest, "Stored digest mismatch. Keep the original.")
    if args.operation != "verify":
        extra = 0 if existing else info.st_size
        report["available_bytes"] = available(root)
        fits = existing or (len(objects) < LIMIT and used + extra <= budget
                            and extra + reserve <= report["available_bytes"])
        report.update(duplicate=existing, additional_bytes=extra, fits=fits)
        if args.operation == "save":
            require(fits, "Store limit or free space reserve reached. Run plan.")
            if not existing:
                publish(root, args, info, name, reserve)
                report["objects"] += 1
                report["stored_bytes"] += extra
            os.fsync(root)
            report["available_bytes"] = available(root)
    return dict(report, sha256=digest, object=name, bytes=info.st_size,
                checked_utc=datetime.now(timezone.utc).isoformat())


def run(argv):
    args = options(argv)
    require(os.name == "posix" and sys.version_info >= (3, 11), "Use Unix with Python 3.11+.")
    path = args.directory.rstrip("/")
    require(path and os.path.basename(path) not in (".", ".."), "Name the store directory.")
    root = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_DIRECTORY)
    try:
        return locked(root, args)
    finally:
        os.close(root)


if __name__ == "__main__":
    try:
        print(json.dumps(run(sys.argv[1:])))
    except (Refused, OSError, ValueError) as error:
        print(json.dumps(dict(error=str(error) if isinstance(error, Refused)
                              else "Check store access, lock and disk. Retry save and verify.")))
        sys.exit(2)

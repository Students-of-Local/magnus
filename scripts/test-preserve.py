"""Deterministic offline preservation tests. Pass the compiled CLI path."""
import fcntl
import hashlib
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

repo = Path(__file__).resolve().parents[1]
spec = spec_from_file_location("preserve", repo / "crates/lss-cli/src/local/preserve.py")
store = module_from_spec(spec)
spec.loader.exec_module(store)
binary = sys.argv.pop(1)


class Preserve(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.db = self.root / "vault"
        self.db.mkdir(mode=0o700)
        self.src = self.root / "SENTINEL.json"
        self.data = b'{"status":200,"final_url":"https://example.org/book","title":"SENTINEL","markdown":"steam valve"}'
        self.src.write_bytes(self.data)
        self.pin = hashlib.sha256(self.data).hexdigest()
        self.obj = self.db / (self.pin + ".blob")

    def cli(self, *args, fail=False):
        p = subprocess.run([binary, "local", "preserve", self.db, *args], capture_output=True, timeout=10)
        self.assertFalse(p.stderr)
        self.assertNotIn(b"SENTINEL", p.stdout)
        self.assertNotIn(os.fsencode(self.root), p.stdout)
        self.assertEqual(p.returncode, 2 if fail else 0, p.stdout)
        reply = json.loads(p.stdout)
        self.assertEqual("error" in reply, fail)
        return reply

    def save(self):
        return store.run([str(self.db), "save", str(self.src), "--reserve-mib", "1"])

    def test_offline(self):
        plan = self.cli("plan", self.src, "--reserve-mib", "1")
        self.assertEqual(plan["additional_bytes"], len(self.data))
        self.assertEqual(self.cli("status")["objects"], 0)
        for args in [("verify", "../SENTINEL"), ("plan", self.src, "--sha256", "BAD"),
                     ("save", self.src, "--sha256", "a"*63)]:
            self.assertIn("lowercase SHA256", self.cli(*args, fail=True)["error"])
        self.cli("save", self.src, "--sha256", "0"*64, fail=True)
        receipt = self.cli("save", self.src, "--sha256", self.pin, "--reserve-mib", "1")
        self.assertEqual(receipt["object"], self.obj.name)
        self.assertEqual(self.obj.stat().st_mode & 0o777, 0o600)
        self.assertTrue(self.cli("save", self.src, "--reserve-mib", "999999999")["duplicate"])
        self.src.write_bytes(b"changed")
        self.assertEqual(self.save()["objects"], 2)
        self.src.unlink()
        self.assertEqual(self.cli("verify", self.pin)["bytes"], len(self.data))
        cmd = [sys.executable, "-I", repo / "scripts/lss-evidence", "--db", self.root / "index.db"]
        subprocess.check_output([*cmd, "add", "book"], input=self.obj.read_bytes())
        result = json.loads(subprocess.check_output([*cmd, "search", "steam valve"]))
        self.assertEqual(result["hits"][0]["url"], "https://example.org/book")

    def test_corrupt_or_unsafe(self):
        self.save()
        alias = self.root / "alias"
        alias.symlink_to(self.db)
        for source in (self.obj, alias / self.obj.name):
            for op in ("plan", "save"):
                self.assertIn("independent", self.cli(op, source, fail=True)["error"])
        self.db, original = alias, self.db
        self.cli("status", fail=True)
        self.db = original
        self.obj.write_bytes(b"x" * len(self.data))
        self.cli("verify", self.pin, fail=True)
        for op in ("plan", "save"):
            self.cli(op, self.src, fail=True)
        self.assertEqual(self.obj.read_bytes(), b"x" * len(self.data))
        self.obj.unlink()
        self.obj.symlink_to(self.src)
        self.cli("status", fail=True)
        self.obj.unlink()
        alias.unlink()
        alias.symlink_to(self.src)
        self.cli("save", alias, fail=True)
        self.db.chmod(0o755)
        self.cli("status", fail=True)

    def test_limits_and_lock(self):
        fd = os.open(self.db, os.O_DIRECTORY | os.O_RDONLY)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX)
            for args in [("status",), ("plan", self.src), ("save", self.src), ("verify", self.pin)]:
                self.assertIn("lock", self.cli(*args, fail=True)["error"])
        finally:
            os.close(fd)
        with patch.object(store, "LIMIT", 1):
            self.save()
            self.assertTrue(self.save()["duplicate"])
            self.src.write_bytes(b"new")
            with self.assertRaises(store.Refused):
                self.save()
        self.src.write_bytes(b"X" * store.MIB)
        with patch.object(store, "available", return_value=10**12):
            self.assertFalse(store.run([str(self.db), "plan", str(self.src), "--budget-mib", "1"])["fits"])
        self.cli("save", self.src, "--budget-mib", "1", fail=True)
        self.cli("save", self.src, "--reserve-mib", "999999999", fail=True)
        self.assertEqual(list(self.db.iterdir()), [self.obj])

    def test_lost_space_and_changed_input(self):
        self.save()
        self.src.write_bytes(b"X" * (store.MIB + 1))
        for ok in (3, 4):  # loss at second chunk or just before publication
            with patch.object(store, "available", side_effect=[10**10]*ok+[0]), self.assertRaises(store.Refused):
                self.save()
            self.assertEqual(list(self.db.iterdir()), [self.obj])
        for replace in (False, True):
            def change(fd):
                if replace:
                    self.src.unlink()
                self.src.write_bytes(b"Y" * (store.MIB + 1))
                return 10**10
            with patch.object(store, "available") as free:
                free.side_effect = lambda fd: change(fd) if free.call_count == 3 else 10**10
                with self.assertRaises(store.Refused):
                    self.save()
            self.assertEqual(list(self.db.iterdir()), [self.obj])

        self.src.write_bytes(b"")
        self.cli("plan", self.src, fail=True)
        with patch.object(store, "MAX_BYTES", len(self.data)):
            self.src.write_bytes(self.data + b"X")
            with self.assertRaisesRegex(store.Refused, "regular file"):
                self.save()
        # Simulate a pathname switch while leaving the open inode untouched.
        info = self.src.stat()
        with patch.object(os, "stat", return_value=self.obj.stat()), self.assertRaises(store.Refused):
            store.scan(self.src, info)

    def test_changed_between_passes(self):
        original = store.scan
        def changed(*args, **kwargs):
            digest = original(*args, **kwargs)
            self.src.write_bytes(b"!" * len(self.data))
            return digest
        with patch.object(store, "scan", changed), self.assertRaises(store.Refused):
            self.save()
        self.assertFalse(list(self.db.iterdir()))

    def test_interruption(self):
        def fail_directory_sync(fd):
            if stat.S_ISDIR(os.fstat(fd).st_mode):
                raise OSError()
            self.assertTrue(stat.S_ISREG(os.fstat(fd).st_mode))
            self.assertFalse(self.obj.exists())
            self.assertEqual(os.fstat(fd).st_size, len(self.data))
        with patch.object(os, "fsync", side_effect=fail_directory_sync) as sync, self.assertRaises(OSError):
            self.save()
        self.assertEqual(sync.call_count, 2)
        self.assertEqual(self.obj.read_bytes(), self.data)
        with patch.object(os, "fsync", wraps=os.fsync) as sync:
            self.assertTrue(self.save()["duplicate"])
            sync.assert_called_once()
        temp = self.db / ".saving-interrupted"
        os.link(self.obj, temp)
        self.cli("status", fail=True)
        self.assertTrue(temp.samefile(self.obj))
        self.assertEqual(hashlib.sha256(temp.read_bytes()).hexdigest(), self.pin)
        temp.unlink()
        self.cli("verify", self.pin)


unittest.main()

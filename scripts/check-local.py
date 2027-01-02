#!/usr/bin/env python3
"""Exercise the local index only against generated exports."""

import json
from pathlib import Path
import runpy
import statistics
import subprocess
import sys
import tempfile
import time

tool = Path(__file__).resolve().with_name("lss-local")


def call(*args, fail=False, stdin=""):
    p = subprocess.run([sys.executable, tool, "--db", db, *args], capture_output=True, input=stdin.encode(), timeout=30)
    assert len(p.stdout) <= 8192 and b"SENTINEL" not in p.stdout + p.stderr
    if fail:
        assert p.returncode and not p.stdout and b"Check export" in p.stderr, p
        return
    assert not p.returncode and not p.stderr, p
    return json.loads(p.stdout)


def row(n, text, **extra):
    return dict({"thread": str(n % 47), "id": str(n), "role": "user", "text": text, "visible": True}, **extra)


def node(parent, text="SENTINEL", **extra):
    msg = dict(id="m", author={"role": "assistant"}, content={"parts": [text], "content_type": "text"},
               metadata={}, recipient="all")
    return {"parent": parent, "message": {**msg, **extra}}


def test_repaired_exports(folder):
    text = folder / "log.md"
    text.write_bytes(b"password:\r\nSENTINEL\r\npublic note\nsecret:\n\nSENTINEL\nsecond public note\n"
                     b"Authorization: Bearer\nSENTINEL\nsecret=other password:\nSENTINEL\n")
    call("build", text)
    assert b"SENTINEL" not in db.read_bytes() and not call("search", "SENTINEL")["hits"]
    assert sorted(h["line"] for h in call("search", "public")["hits"]) == [3, 7]

    history = folder / "conversations.json"
    previous = db.read_bytes()
    for field, value in [("metadata", None), ("recipient", None), ("metadata", []),
                         ("recipient", 1), ("id", "🙂" * 257)]:
        active = node(None, "ordinary text")
        if value is None:
            del active["message"][field]
        else:
            active["message"][field] = value
        history.write_text(json.dumps([{"id": "t", "current_node": "n", "mapping": {"n": active}}]))
        call("build", text, history, fail=True)
        assert db.read_bytes() == previous

    logs = folder / "events.jsonl"
    ids = ["a b", "a  b", "password=SENTINEL", "password=other", "🙂" * 256]
    logs.write_text("\n".join(json.dumps(row(n, "same Authorization: Bearer\nSENTINEL", id=k, thread="t")) for n, k in enumerate(ids)))
    call("build", logs)
    assert b"SENTINEL" not in db.read_bytes()
    found = sorted(call("search", "same")["hits"], key=lambda h: h["record_no"])
    assert [h["record_no"] for h in found] == [1, 2, 3, 4, 5]
    assert found[0]["message"] == found[1]["message"] and found[2]["message"] == found[3]["message"]
    assert found[4]["message"] == ids[4]
    previous = db.read_bytes()
    for field in ("thread", "id"):
        for content in ("", "visible"):
            logs.write_text(json.dumps(row(1, content, **{field: "x" + " " * 1024})))
            call("build", text, logs, fail=True)
            assert db.read_bytes() == previous


def test_labeled_addresses(folder):
    path = folder / "network.txt"
    path.write_text("src:2001:db8::1\ndevice:2001:db8::1\nc:2001:db8::1\n"
                    "src:c:2001:db8::1\n[src:2001:db8::1]\n::ffff:192.0.2.1\n"
                    "src:::ffff:192.0.2.1\nsrc:192.0.2.1\nfe80::1%eth0 src:2001:db8::1\n", encoding="utf-8")
    call("build", path)
    for value, expected in [("2001:db8::1", [1, 2, 5, 9]), ("c:2001:db8::1", [3, 4]),
                            ("192.0.2.1", [8]), ("::ffff:192.0.2.1", [6, 7])]:
        assert sorted(h["line"] for h in call("search", "--literal", value)["hits"]) == expected, value


def test_phone_punctuation(folder):
    path = folder / "numbers.txt"
    path.write_text('tel="+44 20 7946 0958"\n+44 20 7946 0958!\n'
                    'tel:‘+44 20 7946 0958’\n+44 20 7946 0958, 1234\n'
                    '1234; 20 7946 0958\n', encoding="utf-8")
    call("build", path)
    for value, exact, uncertain in [("20 7946 0958", [5], [1, 2, 3, 4]),
                                     ("+44 20 7946", [], [1, 2, 3, 4]),
                                     ("+44 20 7946 0958", [1, 2, 3, 4], [])]:
        result = call("search", "--literal", value)
        assert sorted(h["line"] for h in result["hits"]) == exact, value
        assert sorted(h["line"] for h in result["possible"]) == uncertain, value


def test_skipped_ids(folder):
    path, notes = folder / "conversations.json", folder / "kept.md"
    notes.write_text("original")
    call("build", notes)
    previous = db.read_bytes()
    notes.write_text("replacement")
    large = "🙂" * 256 + "x"
    for thread, active, side in [
            ("t", node(None, id=large, recipient="private"), node(None)),
            ("t", node(None, id=large, metadata={"hidden": True}), node(None)),
            ("t", node(None, id=large, author={"role": "system"}), node(None)),
            ("t", node(None, "visible"), node(None, id=large)),
            (large, node(None, recipient="private"), node(None))]:
        path.write_text(json.dumps([{"id": thread, "current_node": "a", "mapping": {"a": active, "b": side}}]))
        call("build", notes, path, fail=True)
        assert db.read_bytes() == previous


def test_empty_messages(folder):
    notes, logs, path = folder / "notes.txt", folder / "events.jsonl", folder / "conversations.json"
    notes.write_text("\nkept\n \n")
    logs.write_text("\n".join(json.dumps(row(i, text)) for i, text in enumerate(["", "  ", "visible"])))
    empty = node(None, content={"content_type": "text", "parts": []})
    path.write_text(json.dumps([{"id": "t", "current_node": "a", "mapping": {"a": empty}}]))
    assert call("build", notes, logs, path) == {"indexed": 2, "skipped": 3}
    assert call("search", "visible")["hits"][0]["record_no"] == 3


def test_numeric_context(folder):
    path = folder / "numeric.txt"
    path.write_text("+44 20 - 7946 0958\n7946 0958 - 1234\n7946 0958, 1234\n"
                    "dc:192.0.2.1\nabc:192.0.2.1\n2001:db8::192.0.2.1\n"
                    "client:2001:db8::1 555-0100\n555-0100 client:2001:db8::1\n"
                    "2001:db8::1 555-0100\n555-0100 2001:db8::1\n", encoding="utf-8")
    call("build", path)
    def lines(q, key="hits"):
        return sorted(h["line"] for h in call("search", "--literal", q)[key])
    assert lines("7946 0958") == [3] and lines("7946 0958", "possible") == [1, 2]
    assert lines("+44 20 - 7946 0958") == [1]
    assert lines("192.0.2.1") == [4, 5] and lines("2001:db8::192.0.2.1") == [6]
    assert lines("555-0100") == [7, 8, 9, 10] and not lines("555-0100", "possible")


def test_identifier_fields(folder):
    path = folder / "incident.txt"
    path.write_text("email=a@example.org src:192.0.2.1 +44 20 7946 0958\n"
                    "name=a@example.org workemail=a@example.org foo%a@example.org\n"
                    "MAIL=a@example.org 7946 0958\n"
                    "foo+email=a@example.org alias.mail=a@example.org\n", encoding="utf-8")
    call("build", path)
    for value, expected in [("a@example.org", [1, 3]), ("192.0.2.1", [1]),
                            ("7946 0958", [3]), ("20 7946 0958", []), ("+44 20 7946 0958", [1])]:
        assert sorted(h["line"] for h in call("search", "--literal", value)["hits"]) == expected, value


def test_phone_spans(folder):
    path = folder / "calls.txt"
    path.write_text("tel:+44 20 7946 0958\nphone=+44-20 7946 0958\n"
                    "field=(020) 7946 0958\nphone=+44 20 7946 0958; other=7946 0958\n"
                    "src:192.0.2.1 7946 0958\n7946 0958 1234\n", encoding="utf-8")
    call("build", path)
    for value, expected in [("20 7946 0958", []), ("7946 0958", [4, 5]),
                            ("+44-20 7946 0958", [2]), ("(020) 7946 0958", [3]),
                            ("+44 20 7946 0958", [1, 4]), ("020", []), ("7946", [])]:
        assert sorted(h["line"] for h in call("search", "--literal", value)["hits"]) == expected, value


def test_phone_context(folder):
    path = folder / "context.txt"
    path.write_text("Call (555-0100) today\n(+44 20 7946 0958)\n(020) 7946 0958\n"
                    "+٤٤ 20 7946 0958\n20 7946 0958 ١٢٣\n20 7946 0958, ١٢٣\n"
                    "192.0.2.1:443 555-0100\n[2001:db8::1]:443 555-0100\n"
                    "555-0100 [2001:db8::1]:443\n555-0100 192.0.2.1:443\n"
                    "555-0100 443\n(020)7946 0958\nsrc:[2001:db8::1]:443 555-0100\n", encoding="utf-8")
    call("build", path)
    for query, exact, possible in [("555-0100", [1, 7, 8, 9, 10, 13], [11]),
                                    ("+44 20 7946 0958", [2], []), ("020", [], [3, 12]),
                                    ("+٤٤ 20 7946 0958", [4], []), ("١٢٣", [6], [5]),
                                    ("20 7946 0958", [6], [2, 4, 5])]:
        result = call("search", "--literal", query, "--limit", "10")
        assert sorted(h["line"] for h in result["hits"]) == exact, query
        assert sorted(h["line"] for h in result["possible"]) == possible, query


def test_phone_edges(folder):
    path = folder / "punctuation.txt"
    path.write_text('tel="+44 20 7946 0958".\n“+44 20 7946 0958”.\n'
                    '+44 20 – 7946 0958\n7946 0958 – 1234\n+44 20 ‑ 7946 0958\n'
                    '20 7946–0958 1234\n7946 0958, 1234\n7946 0958; 1234\n'
                    '“7946 0958” 1234\n', encoding="utf-8")
    call("build", path)
    for query, exact, possible in [("+44 20 7946", [], [1, 2]), ("20 7946 0958", [], [1, 2]),
                                    ("+44 20 7946 0958", [1, 2], []), ("7946–0958", [], [6]),
                                    ("7946 0958", [7, 8, 9], [1, 2, 3, 4, 5]),
                                    ("+44 20 – 7946 0958", [3], []), ("7946-0958", [], [])]:
        result = call("search", "--literal", query, "--limit", "10")
        assert sorted(h["line"] for h in result["hits"]) == exact, query
        assert sorted(h["line"] for h in result["possible"]) == possible, query


def test_message_unicode(folder):
    notes, logs, chat = folder / "kept.md", folder / "text.jsonl", folder / "conversations.json"
    notes.write_text("original")
    call("build", notes)
    snapshot = db.read_bytes()
    notes.write_text("replacement")
    for text in ("one\ud800two", "one\udffftwo", "one🙂two"):
        logs.write_text(json.dumps(row(1, text)))
        active = node(None, content={"content_type": "text", "parts": ["prefix", text]})
        chat.write_text(json.dumps([{"id": "t", "current_node": "n", "mapping": {"n": active}}]))
        for path in (logs, chat):
            if text == "one🙂two":
                call("build", notes, path)
                assert call("search", "--literal", text)["hits"][0]["message"] == ("1" if path == logs else "m")
            else:
                call("build", notes, path, fail=True)
                assert db.read_bytes() == snapshot and call("search", "original")["hits"]


def test_phone_neighbors(folder):
    path = folder / "neighbors.txt"
    path.write_text("+44 20 7946 0958/office\n+44 20 7946 0958/1234\n"
                    "office/20 7946 0958\n+44 20 7946, 0958/office\n"
                    "+44 20 7946 192.0.2.1:443\n+44 20 7946 [2001:db8::1]:443\n"
                    "+44 20 7946 0958!desk\n+44 20 7946 0958?”\n"
                    "+44 20 7946 0958x123\n+44 20 7946 0958ext.123\n", encoding="utf-8")
    call("build", path)
    for query, exact, possible in [("+44 20 7946", [4, 5, 6], [1, 2, 7, 8, 9, 10]),
                                   ("+44 20 7946 0958", [1, 2, 7, 8], []),
                                   ("7946 0958", [], [1, 2, 3, 7, 8])]:
        result = call("search", "--literal", query, "--limit", "10")
        assert sorted(h["line"] for h in result["hits"]) == exact, query
        assert sorted(h["line"] for h in result["possible"]) == possible, query


def test_phone_fields(folder):
    path = folder / "fields.txt"

    def check(rows, queries):
        path.write_text("\n".join(rows), encoding="utf-8")
        call("build", path)
        for query, exact, possible in queries:
            result = call("search", "--literal", query, "--limit", "10")
            assert sorted(h["line"] for h in result["hits"]) == exact, query
            assert sorted(h["line"] for h in result["possible"]) == possible, query

    check(["Room2 555-0100", "555-0100 2nd floor", "Hall２ 555-0100", "555-0100 4ème",
           "555-0100 0958", "555-0100 0958/office", "555-0100 0958x123", "555-0100 0958ext.123"],
          [("555-0100", [1, 2, 3, 4], [5, 6, 7, 8])])
    check(["（03） 1234 5678", "（03）1234 5678", "（1234 5678）", "12 （1234 5678）",
           "（03）, 1234 5678", "（03） 1234 5678 90", "(03) 1234 5678", "(03)1234 5678", "1（03）"],
          [("1234 5678", [3, 5], [1, 2, 4, 6, 7, 8]), ("（03） 1234 5678", [1], [6]),
           ("（03）", [5], [1, 2, 6, 9]), ("(03)", [], [7, 8]), ("(03) 1234 5678", [7], [])])
    neighbors = ["2001:db8::1.", "src:2001:db8::1!", "[2001:db8::1]:443。", "192.0.2.1:443.”", "443."]
    check([text for field in neighbors for text in (field + " 555-0100", "555-0100 " + field)],
          [("555-0100", list(range(1, 9)), [9, 10])])


def test_scoped_addresses(folder):
    path = folder / "scoped.txt"
    for size in (1, 34, 36, 100, 410):
        suffix = "db8::1%" + "z" * size
        full = "2001:" + suffix
        path.write_text(f"{full}\nsrc:{full}\n[{full}]:443\nsource:{suffix}\n")
        call("build", path)
        for query, lines in [(suffix, [4]), (full, [1, 2, 3]), ("2001:db8::1", [])]:
            result = call("search", "--literal", query)
            assert sorted(h["line"] for h in result["hits"]) == lines, query


def test_skipped_unicode(folder):
    notes, logs, chat = folder / "kept.md", folder / "rows.jsonl", folder / "conversations.json"
    notes.write_text("original")
    call("build", notes)
    previous = db.read_bytes()
    notes.write_text("replacement")
    for bad in ("one\ud800two", "one\udffftwo"):
        for record in (row(1, bad, visible=False), row(2, bad, role="tool"), row(3, "hidden", role=bad)):
            logs.write_text(json.dumps(row(0, "valid")) + "\n" + json.dumps(record))
            call("build", notes, logs, fail=True)
            assert db.read_bytes() == previous and call("search", "original")["hits"]
        nodes = {"a": node(None, "visible"), "b": node(None, bad, recipient="private")}
        chat.write_text(json.dumps([{"id": "t", "current_node": "a", "mapping": nodes}]))
        call("build", notes, chat, fail=True)
        assert db.read_bytes() == previous
    logs.write_text(json.dumps(row(1, "SENTINEL🙂", visible=False)) + "\n" +
                    json.dumps(row(2, "SENTINEL🙂", role="tool")))
    assert call("build", notes, logs) == {"indexed": 1, "skipped": 2}
    assert b"SENTINEL" not in db.read_bytes() and call("search", "replacement")["hits"]


def test_ambiguous_evidence(folder):
    path = folder / "ambiguous.txt"
    path.write_text("555-0100 555-0199\n+44 20 7946 0958\n555-0100, 555-0199\n"
                    "555-0100 555-0199; confirmed=555-0100\n", encoding="utf-8")
    call("build", path)
    find = lambda q, n=5: call("search", "--literal", q, "--limit", str(n))
    result = find("555-0100")
    assert sorted(hit["line"] for hit in result["hits"]) == [3, 4]
    assert [hit["line"] for hit in result["possible"]] == [1]
    assert result["possible"][0]["reason"] == "adjacent_numeric_group"
    suffix = find("7946 0958")
    assert not suffix["hits"] and suffix["possible"][0]["line"] == 2
    assert find("555-0199", 1)["hits"][0]["line"] == 3 and find("555-0199", 1)["more"]
    assert not find("555-0199", 1)["possible"]


with tempfile.TemporaryDirectory() as root:
    folder = Path(root).resolve()
    db = folder / "private" / "snapshot.db"
    notes, chats, history = (folder / f for f in ("notes.md", "chats.jsonl", "conversations.json"))
    notes.write_text("one\nLunar transit 東京\nEND\nBEGIN\n", encoding="utf-8")
    records = [row(1, "Lunar eclipse password=SENTINEL", thread="token=SENTINEL"),
               row(2, "SENTINEL", role="system"), row(3, "SENTINEL", visible=False),
               row(4, "a@example.org 192.0.2.1 555-0100 [2001:db8::1]", role="assistant"),
               row(5, "a.example.org 192-0-2-1 555.0100 2001:db8::1:2 foo%a@example.org +1 555-0100"), row(6, "a@example.org.net 192.0.2.11 555-0100-4"),
               row(7, "Lunar launch", id="password=SENTINEL")]
    records.append(row(8, "co\u0301de\u2028and\u2029t\u0301est"))
    chats.write_bytes(b"\r\n".join(json.dumps(r, ensure_ascii=False).encode() for r in records) + b"\n")
    chain = {"root": node(None, "moon rise"), "side": node("root"), "tool": node("root", recipient="private"),
             "hidden": node("tool", metadata={"is_visually_hidden_from_conversation": True}),
             "mixed": node("hidden", content={"content_type": "text", "parts": ["SENTINEL", {}]}),
             "internal": node("mixed", channel="analysis"), "call": node("internal", channel="final", tool_calls=[{"name": "find"}]),
             "last": node("call", "setting sun", channel="final")}
    export = [{"id": "sky", "current_node": "last", "mapping": chain}]
    history.write_text(json.dumps(export), encoding="utf-8")
    assert call("build", notes, chats, history) == {"indexed": 12, "skipped": 8}
    assert db.stat().st_mode & 0o777 == 0o600 and db.parent.stat().st_mode & 0o777 == 0o700
    snapshot = db.read_bytes()
    assert b"SENTINEL" not in snapshot
    assert len(call("search", "lunar")["hits"]) == 3
    assert call("search", "東京 lunar")["hits"][0]["line"] == 2
    assert call("search", "--phrase", "moon rise")["hits"][0]["thread"] == "sky"
    for query in ["end begin", "rise setting", "eclipse launch", 'lunar" OR "transit']:
        assert not call("search", "--phrase", query)["hits"]
    for mode in [[], ["--phrase"]]:
        assert call("search", *mode, "co\u0301de and t\u0301est")["hits"][0]["message"] == "8"
    for identifier in ["a@example.org", "192.0.2.1", "555-0100", "2001:db8::1"]:
        assert [h["message"] for h in call("search", "--literal", "-", stdin=identifier)["hits"]] == ["4"]

    call("search", "--stream", stdin="x" * 481 + "\n", fail=True)
    assert call("search", "--stream", stdin="東京\n")["hits"][0]["line"] == 2
    bad = folder / "SENTINEL.jsonl"
    for line in [json.dumps(records[0]) + "\n\n" + json.dumps(records[1]),
                 json.dumps({k: v for k, v in records[0].items() if k != "visible"}), "SENTINEL", json.dumps(row(1, "test", id=" ")), json.dumps(row(1, "test", thread="")), json.dumps({**records[0], "channel": "analysis"}), json.dumps(records[0]).replace(
            '"visible": true', '"visible": false, "visible": true'), json.dumps({"text": "SENTINEL"})]:
        bad.write_text(line, encoding="utf-8")
        call("build", notes, bad, fail=True)
    for content in [{"content_type": "text"}, {"content_type": "text", "parts": "SENTINEL"}]:
        chain["last"] = node("internal", content=content)
        history.write_text(json.dumps(export), encoding="utf-8")
        call("build", notes, history, fail=True)
        assert db.read_bytes() == snapshot
    chain["last"] = node("internal", "setting sun")
    history.write_text(json.dumps(export).replace('"id": "sky"', '"id": "x", "id": "sky"'), encoding="utf-8")
    call("build", notes, history, fail=True)
    for parent in ["last", "absent"]:
        chain["root"]["parent"] = parent
        history.write_text(json.dumps(export), encoding="utf-8")
        call("build", notes, history, fail=True)
    for name in [".private.md", "tokens.txt", "auth.txt", "notes.csv", "api_keys.txt", "apikey.txt", "API-Key.md"]:
        invalid = folder / name
        invalid.write_text("SENTINEL", encoding="utf-8")
        call("build", notes, invalid, fail=True)
    real_db = db
    db = folder / "SENTINEL.db"
    db.symlink_to(db)
    call("search", "test", fail=True)
    db = real_db
    linked = folder / "linked.txt"
    linked.symlink_to(notes)
    bridge = folder / "bridge"
    bridge.symlink_to(folder, target_is_directory=True)
    for path in [linked, bridge / notes.name, folder]:
        call("build", path, fail=True)
    with bad.open("wb") as f:
        f.truncate(64 * 1024 * 1024 + 1)
    call("build", notes, bad, fail=True)
    db.chmod(0o644)
    call("search", "lunar", fail=True)
    db.chmod(0o600)
    db.parent.chmod(0o755)
    call("build", notes, fail=True)
    db.parent.chmod(0o700)
    assert db.read_bytes() == snapshot
    assert call("search", "lunar")["hits"]

    test_repaired_exports(folder)
    test_labeled_addresses(folder)
    test_phone_punctuation(folder)
    test_skipped_ids(folder)
    test_empty_messages(folder)
    test_numeric_context(folder)
    test_identifier_fields(folder)
    test_phone_spans(folder)
    test_phone_context(folder)
    test_phone_edges(folder)
    test_message_unicode(folder)
    test_phone_neighbors(folder)
    test_phone_fields(folder)
    test_scoped_addresses(folder)
    test_skipped_unicode(folder)
    test_ambiguous_evidence(folder)
    second = folder / "sub" / notes.name
    second.parent.mkdir()
    second.write_bytes(notes.read_bytes())
    prefix = "x" * 129
    chats.write_text("\n".join(json.dumps(row(i, text, id=prefix + str(i), thread=prefix + str(i)))
                               for i, text in enumerate(["+44 20 7946 0958", "src:192.0.2.1 client:2001:db8::1",
                                                         "ip:2001:db8::192.0.2.1", "7946 0958"])))
    call("build", notes, second, chats)
    assert {h["source_no"] for h in call("search", "lunar")["hits"]} == {1, 2}
    assert {h["thread"] for h in call("search", "7946")["hits"]} == {prefix + "0", prefix + "3"}
    for identifier, want in [("7946 0958", [3]), ("+44 20 7946 0958", [0]), ("20 7946 0958", []),
                             ("+44 20 7946", []), ("192.0.2.1", [1]), ("2001:db8::1", [1])]:
        assert [h["message"] for h in call("search", "--literal", identifier)["hits"]] == [prefix + str(i) for i in want]
    notes = folder / "authors.txt"
    notes.write_text(("match " + "🌍" * 600 + " x\n") * 20, encoding="utf-8")
    call("build", notes)
    assert not call("search", "lunar")["hits"]
    assert call("search", "match", "--limit", "10")["more"]
    # Use small limits for exact byte boundaries and combined-budget rollback.
    build = runpy.run_path(str(tool))["build"]
    build.__globals__["LIMIT"] = notes.stat().st_size
    build.__globals__["LIMIT"] -= 1
    try:
        build(db, [notes])
        raise AssertionError("per-file budget")
    except ValueError:
        pass
    build.__globals__["LIMIT"] += 1
    build(db, [notes, notes])
    snapshot = db.read_bytes()
    try:
        build(db, [notes, notes, chats])
        raise AssertionError("aggregate budget")
    except ValueError:
        assert db.read_bytes() == snapshot

    if "--bench" in sys.argv:
        with chats.open("w", encoding="utf-8") as f:
            for i in range(10000):
                print(json.dumps(row(i, f"Please check the draft notes for release {i}. See reference project{i}.")), file=f)
        start = time.perf_counter()
        assert call("build", chats)["indexed"] == 10000
        elapsed = time.perf_counter() - start
        samples = []
        for i in range(10):
            start = time.perf_counter()
            assert call("search", f"project{i * 997}")["hits"][0]["message"] == str(i * 997)
            samples.append((time.perf_counter() - start) * 1000)
        print(f"10,000 messages: build {elapsed:.3f} s, median of 10 separate query processes {statistics.median(samples):.1f} ms")
        with subprocess.Popen([sys.executable, tool, "--db", db, "search", "--stream"],
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
            warm = []
            for i in range(101):
                start = time.perf_counter()
                proc.stdin.write(f"project{i}\n".encode())
                proc.stdin.flush()
                assert json.loads(proc.stdout.readline())["hits"][0]["message"] == str(i)
                warm.append((time.perf_counter() - start) * 1000)
            proc.stdin.close()
            assert proc.wait(timeout=5) == 0
        print(f"100 warm requests, median {statistics.median(warm[1:]):.3f} ms")
    print("Local export, privacy, rollback and search checks passed.")

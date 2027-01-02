"""Offline CLI regression tests. All content and IDs are synthetic."""

from contextlib import closing
import hashlib
import json
import os
import runpy
import sqlite3
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

tool = Path(__file__).with_name("lss-evidence")
link = "https://www.youtube.com/watch?v=abc0123_-YZ"
clip = {
    "url": link + "&ref=tracking",
    "cues": [{"start_ms": 2345, "end_ms": 3250, "text": "piano hammer"}],
}
post = "https://www.reddit.com/r/test/comments/ab12/"
thread = {
    "post": {"url": post, "title": "Piano repair"},
    "comments": [{"id": "t1_c1", "body": "piano action hammer"}],
}


class InspectionLines(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        source = Path(__file__).resolve().parents[1] / "crates/lss-cli/src/local/inspect_data.py"
        cls.lines = staticmethod(runpy.run_path(str(source))["lines"])

    def test_record_limit_precedes_iteration(self):
        prefix = b"\n" * 1_999_999
        for last in (b"a\n", b"a"):
            self.assertEqual(next(self.lines(prefix + last)), (1, ""))
            with self.assertRaises(ValueError):
                next(self.lines(b"\n" + prefix + last))
            # UnicodeDecodeError also subclasses ValueError. The record limit
            # must stop this file before even its first invalid byte is decoded.
            with self.assertRaises(ValueError) as caught:
                next(self.lines(b"\xff\n" + prefix + last))
            self.assertIs(type(caught.exception), ValueError)

    def test_line_boundaries_and_invalid_tails(self):
        self.assertEqual(list(self.lines(b"")), [])
        self.assertEqual(list(self.lines(b" \r\nA\rB\n c ")), [(1, ""), (2, "A\rB"), (3, "c")])
        end = b"x" * ((1 << 20) - 1)
        self.assertEqual(next(self.lines(end + b"\n")), (1, end.decode()))
        for tail in (end + b"x\n", b"\x00", b"\xff"):
            rows = self.lines(b"ok\n" + tail)
            self.assertEqual(next(rows), (1, "ok"))
            with self.assertRaises(ValueError):
                next(rows)


@unittest.skipUnless(os.name == "posix", "private point indexes require Unix")
class PlaceClues(unittest.TestCase):
    names = ["Clock Tower", "Cafe Nord"]

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.db = Path(tmp.name) / "private.db"
        self.exe = Path(__file__).resolve().parents[1] / "target/debug/lss"

    def command(self, op, data, fail=False):
        p = subprocess.run([self.exe, "local", "places", op, self.db], input=data.encode(),
                           capture_output=True, timeout=30)
        self.assertEqual(p.returncode, 2 if fail else 0, p.stdout[:200])
        self.assertNotIn(b"PRIVATE", p.stdout+p.stderr)
        self.assertNotIn(os.fsencode(self.db), p.stdout+p.stderr)
        obj = json.loads(p.stdout)
        if fail:
            self.assertEqual(list(obj), ["error"])
        return obj

    def index(self, data):
        self.command("index", "name,latitude,longitude,region,kind\n"+data)

    def find(self, fail=False, **changes):
        req = dict(names=self.names, radius_km=3) | changes
        return self.command("clues", json.dumps(req), fail)

    def test_ambiguity_and_nearest_evidence(self):
        self.index("Old Clock-Tower,0,179.99,,\n"
                   "Café Nord,0,-179.99,,\n"
                   "Clock Tower,0,0,,\n"
                   "Bistro / Café Nord,0,0.01,,\n"
                   "Café Nord,0,-0.01,,\n"
                   "Library,0,179.98,,\n"
                   "Clock Tower,0,90,,\n")
        report = self.find(limit=1)
        self.assertEqual((report["anchors"], report["total"], report["more"]), (3, 2, True))
        self.assertEqual(report["coordinates"], "reference_point_only")
        self.assertEqual(len(report["hits"]), 1)
        hit = report["hits"][0]
        self.assertEqual((hit["line"], hit["support"][0]["line"]), (4, 5))
        self.assertFalse(self.find(limit=2)["more"])
        narrowed = self.find(names=self.names+["Library"])
        hit, = narrowed["hits"]
        self.assertEqual((hit["line"], hit["longitude"]), (2, 179.99))
        self.assertEqual([s["line"] for s in hit["support"]], [3, 7])
        self.assertEqual(self.find(radius_km=1)["total"], 0)

    def test_vowel_marks_are_part_of_the_name(self):
        self.index("का,0,0,,\nLibrary,0,0.01,,\nक,0,0.02,,\nक्,0,0.005,,\n")
        hit, = self.find(names=["क", "Library"])["hits"]
        self.assertEqual(hit["line"], 4)
        hit, = self.find(names=["क्", "का", "क"])["hits"]
        self.assertEqual((hit["line"], [s["line"] for s in hit["support"]]), (5, [2, 4]))
        self.find(True, names=["™", "Library"])

    def test_accents_and_distinct_clues(self):
        self.index("Αθήνα,0,0,,\nLibrary,0,0.01,,\nСофия,0,0.005,,\n")
        hit, = self.find(names=["Αθηνα", "Library"])["hits"]
        self.assertEqual(hit["line"], 2)
        hit, = self.find(names=["Library", "ΑΘΗΝΑ", "Со́фия"])["hits"]
        self.assertEqual([s["line"] for s in hit["support"]], [2, 4])
        self.find(True, names=["Αθήνα", "Αθηνα"])

    def test_full_name_resolves_nested_clues(self):
        self.index("207 St,0,0,,\nInwood-207 St,0,0.01,,\n"
                   "207 St / Inwood-207 St,0,0.001,,\nInwood-207 St / 207 St,0,0.002,,\n")
        hit, = self.find(names=["207 St", "Inwood-207 St"])["hits"]
        self.assertEqual((hit["line"], hit["support"][0]["line"]), (2, 3))

    def test_anchor_specificity_and_nearest_support(self):
        self.index("Old Clock Tower,0,0,,\nCafe Nord,0,0.001,,\n"
                   "Clock Tower,0,10,,\nCafe Nord,0,10.01,,\nCafe Nord East,0,10.005,,\n")
        full, partial = self.find()["hits"]
        self.assertTrue(full["exact_name"])
        self.assertFalse(partial["exact_name"])
        self.assertEqual((full["line"], full["support"][0]["line"]), (4, 6))

    def test_name_only_and_no_shared_support(self):
        self.index("Clock Tower,0,0,,\n"
                   "Cafe Nordic,0,0,,\n"
                   "Cafe / Nord,0,0,,\n"
                   "Bakery,0,0,Cafe Nord,Cafe Nord\n"
                   "Old Clock Tower with Cafe Nord,0,0,,\n"
                   "Clock Tower / Cafe Nord,0,0,,\n"
                   "Cafe Nord,0.02,0.02,,\n")
        self.assertEqual(self.find()["hits"], [])
        self.assertEqual(self.find()["anchors"], 1)

    def test_poles_and_sub_millimeter_order(self):
        self.index("Clock Tower,89.99,0,,\nCafe Nord,89.99,180,,\nCafe Nord,89.98,180,,\n"
                   "Clock Tower,-89.99,0,,\nCafe Nord,-89.99,180,,\nCafe Nord,-89.98,180,,\n"
                   "Clock Tower,0,0,,\nCafe Nord,0,0.010000001,,\n"
                   "Clock Tower,0,10,,\nCafe Nord,0,10.01,,\n")
        hits = self.find(limit=5)["hits"]
        self.assertEqual([h["line"] for h in hits], [10, 8, 2, 5])
        self.assertEqual([h["support"][0]["line"] for h in hits], [11, 9, 3, 6])
        self.assertEqual(hits[0]["support"][0]["distance_km"], hits[1]["support"][0]["distance_km"])

        self.assertEqual(self.find(limit=1)["hits"][0]["line"], 10)

    def test_total_distance_matters_within_radius(self):
        self.index("Clock Tower,0,0,,\nCafe Nord,0,0.01,,\nLibrary,0,0.012,,\n"
                   "Clock Tower,0,10,,\nCafe Nord,0,10.001,,\nLibrary,0,10.013,,\n")
        names = self.names+["Library"]
        for order in (names, [names[0], names[2], names[1]]):
            self.assertEqual([h["line"] for h in self.find(names=order)["hits"]], [5, 2])
        self.assertEqual([h["line"] for h in self.find(names=names, radius_km=1.4)["hits"]], [2])

    def test_private_errors(self):
        self.index("Clock Tower,0,0,,\nCafe Nord,0,0,,\n")
        for update in (dict(names=["PRIVATE"]), dict(names=["A", "á."]), dict(names=["A", "!"]),
                       dict(names=["A", "B"*81]), dict(names=["A", 1]), dict(limit=True),
                       dict(radius_km=0), dict(radius_km=101), dict(extra="PRIVATE")):
            self.find(True, **update)
        valid = json.dumps(dict(names=self.names, radius_km=1))
        self.command("clues", valid.ljust(4096))
        self.command("clues", valid.ljust(4097), True)
        self.command("clues", '{"names":[],"names":["a","b"],"radius_km":1}', True)
        self.db.chmod(0o644)
        self.find(True)

    def test_anchor_cap(self):
        self.index("Clock Tower,0,0,,\n"*256)
        self.assertEqual(self.find()["anchors"], 256)
        self.db.unlink()
        self.index("Clock Tower,0,0,,\n"*257)
        self.find(True)

    def test_visit_cap(self):
        self.index("Clock Tower,0,0,,\n"*100+"Cafe Nord,0,0,,\n"*900)
        self.assertEqual(self.find()["total"], 100)
        self.db.unlink()
        self.index("Clock Tower,0,0,,\n"*100+"Cafe Nord,0,0,,\n"*901)
        self.find(True)


class Index(unittest.TestCase):
    def test_gedcom_event_filters_before_paging(self):
        decoys = [
            "1 BIRT\n2 DATE 1880\n1 BURI\n2 PLAC São Miguel",
            "1 BIRT\n2 DATE 1880\n1 BIRT\n2 PLAC São Miguel",
            "1 BIRT\n2 DATE 1880\n2 SOUR @S@\n3 PLAC São Miguel",
            "1 BIRT\n2 DATE 18\n3 CONC 80\n2 PLAC São Miguel",
            "1 BIRT\n2 DATE 1879\n3 CONT 1880\n2 PLAC São Miguel",
            "1 BIRT\n2 DATE 1880\n2 PLAC São Mi\n3 CONC guel",
            "1 BIRT\n2 DATE 11880\n2 PLAC São Miguel",
            "1 BIRT\n2 DATE 1880\n2 PLAC São Miguelito",
            "1 BIRT\n2 DATE 1880\n2 PLAC São\n3 CONT Miguel",
        ]
        records = [f"0 @D{i}@ INDI\n1 NAME Ada Ada Ada\n{d}\n" for i, d in enumerate(decoys)]
        records += [f"0 @I{i}@ INDI\n1 NAME Ada\n1 BIRT\n2 DATE ABT 1880\n2 PLAC São-Miguel, Island\n"
                    for i in range(2)]
        tree = "0 HEAD\n" + "".join(records) + "0 @F@ FAM\n1 MARR\n2 DATE 1880\n2 PLAC São Miguel\n0 TRLR"
        self.load("gedcom", tree.encode())
        flags = ["--local", "--source", "gedcom", "--event", "BIRT", "--year", "1880",
                 "--place", "sao miguel", "--limit", "1"]
        ranked = self.cli("search", "Ada", *flags)
        self.assertEqual(ranked["hits"][0]["locator"], "@I0@")
        first = self.cli("search", "Ada", *flags, "--order", "index")
        last = self.cli("search", "Ada", *flags, "--order", "index", "--after", str(first["next_after"]))
        self.assertEqual([page["hits"][0]["locator"] for page in (first, last)], ["@I0@", "@I1@"])
        self.assertFalse(last["more"])
        self.assertIn("ABT 1880", self.cli("show", "tree", last["hits"][0]["locator"])["record"])
        many = self.cli("search-many", *flags, doc=["Ada", "missing"])
        self.assertEqual(many[0]["hits"], ranked["hits"])
        self.assertFalse(many[1]["hits"])
        query = dict(query="Miguel", source="gedcom", event="MARR", year="1880")
        def stream(**changes):
            return self.cli("search-stream", doc=json.dumps({**query, **changes}).encode() + b"\n")
        self.assertEqual(stream()["hits"][0]["locator"], "@F@")
        for bad in [dict(source="csv"), dict(event=None), dict(place=None), dict(year=1880),
                    dict(event="NAME"), dict(place="!!!"), dict(year="188"), dict(year=None),
                    dict(year="１８８０"), dict(place="x" * 121)]:
            self.assertEqual(stream(**bad), {"error": "invalid_request"})
        self.cli("search", "Ada", "--local", "--source", "gedcom", "--year", "1880", ok=False)
        self.cli("search", "Ada", "--event", "BIRT", ok=False)

    def test_place_virama(self):
        self.load("gedcom", """0 HEAD
0 @I1@ INDI
1 NAME Ada /Vale/
1 BIRT
2 PLAC क्ल ক্ত
0 @I2@ INDI
1 NAME Ada Rose /Vale/
1 BIRT
2 PLAC कल কত
0 TRLR""".encode())
        flags = ["--local", "--source", "gedcom"]
        for place, key in [("क्ल", "@I1@"), ("कल", "@I2@"), ("ক্ত", "@I1@"), ("কত", "@I2@")]:
            hits = self.cli("search", "Ada", *flags, "--event", "BIRT", "--place", place)["hits"]
            self.assertEqual([h["locator"] for h in hits], [key])

    def test_event_place_words_and_legacy_phrase(self):
        self.load("gedcom", """0 HEAD
0 @I@ INDI
1 NAME Ada /Vale/
1 BIRT
2 PLAC कोटा
0 @F@ FAM
1 NOTE Ada
1 BIRT
2 PLAC कोटा
0 TRLR""".encode())
        flags = ["--local", "--source", "gedcom"]
        self.assertEqual(self.cli("search", "Ada Vale", *flags, "--p"),
                         self.cli("search-many", *flags, "--p", doc=["Ada Vale"])[0])
        for place, ids in [("कोटा", ["@I@"]), ("काटा", []), ("क", [])]:
            hits = self.cli("search", "Ada", *flags, "--event", "BIRT", "--place", place)["hits"]
            self.assertEqual([h["locator"] for h in hits], ids)
        self.cli("search", "Ada", *flags, "--place", "Oak", ok=False)
        self.cli("search", "Ada", "--local", "--event", "BIRT", ok=False)

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.db = Path(tmp.name) / "index.db"

    def cli(self, *args, doc=None, ok=True):
        # Install an audit hook in the same interpreter before running the CLI.
        code = """import runpy,sys
def audit(event,args):
    if event.startswith('socket.'): raise AssertionError(event)
sys.addaudithook(audit)
sys.argv=sys.argv[1:]
runpy.run_path(sys.argv[0],run_name='__main__')"""
        result = subprocess.run(
            [sys.executable, "-I", "-c", code, tool, "--db", self.db, *args],
            input=doc if isinstance(doc, bytes) else json.dumps(doc).encode(),
            capture_output=True,
            timeout=10,
        )
        if not ok:
            self.assertEqual(result.stdout, b"")
            self.assertEqual(result.returncode, 1)
            self.assertTrue(result.stderr.startswith(b"Check the LSS response"))
            self.assertNotIn(b"secretvalue", result.stderr)
            return result.stderr
        self.assertEqual(result.returncode, 0, result.stderr)
        if args[0] == "search-many":
            self.assertTrue(result.stdout.endswith(b"\n"))
            lines = result.stdout.splitlines(keepends=True)
            self.assertTrue(all(len(line) <= 16384 for line in lines))
            return list(map(json.loads, lines))
        self.assertLessEqual(len(result.stdout), 16384)
        return json.loads(result.stdout)

    @staticmethod
    def study(num=1, sponsor="Étoile"):
        return {"protocolSection": {
            "identificationModule": {"nctId": f"NCT{num:08d}", "briefTitle": "Étoile"},
            "sponsorCollaboratorsModule": {"leadSponsor": {"name": sponsor}},
            "statusModule": {"lastUpdatePostDateStruct": {"date": "2024-02-29"}, "overallStatus": "COMPLETED"},
            "conditionsModule": {"conditions": ["Example"]},
            "armsInterventionsModule": {"interventions": [{"name": "Sample"}]},
            "outcomesModule": {"primaryOutcomes": [
                {"measure": "Follow-up", "description": "Questionnaire https://example.org/secretvalue"}
            ]},
            "contactsLocationsModule": {"centralContacts": [{"name": "secretvalue"}]},
        }}

    def test_dossier_searches_saved_pages_and_preserves_versions(self):
        url = "https://example.org/manual"
        hit = {"title": "Service manual", "url": url, "snippet": "Chapter overview"}
        page = {"title": "Service manual", "status": 200, "final_url": url,
                "used_archive_fallback": True, "markdown": "Chapter 14 covers the flanged collar."}
        doc = {"hits": [hit], "query": "privatequery", "crawled_pages": [
            dict(page, status=404, markdown="errorpage"), dict(page, markdown="  "), page,
        ]}
        raw = json.dumps(doc).encode()
        first = hashlib.sha256(raw).hexdigest()
        self.assertEqual(self.cli("add", "one", doc=raw),
                         {"indexed": 2, "skipped_pages": 2, "input_sha256": first})
        results = self.cli("search-many", "--phrase",
                           doc=["flanged collar", "chapter", "errorpage", "privatequery"])
        match, = results[0]["hits"]
        self.assertEqual((match["url"], match["locator"], match["origin"], match["input_sha256"]),
                         (url, "/crawled_pages/2", "archive", first))
        self.assertEqual({(h["locator"], h["origin"]) for h in results[1]["hits"]},
                         {("/hits/0", "search_snippet"), ("/crawled_pages/2", "archive")})
        self.assertFalse(results[2]["hits"] or results[3]["hits"])
        second = hashlib.sha256(raw + b"\n").hexdigest()
        self.cli("add", "two", doc=raw + b"\n")
        self.assertEqual({(h["batch"], h["input_sha256"])
                          for h in self.cli("search", "collar")["hits"]},
                         {("one", first), ("two", second)})
        self.cli("add", "one", doc={"hits": [], "crawled_pages": [dict(page, status=500)]})
        remaining, = self.cli("search", "collar")["hits"]
        self.assertEqual(remaining["batch"], "two")

    def test_answer_sources_do_not_turn_summary_or_warnings_into_evidence(self):
        citation = {"url": "https://example.org/bulletin", "title": "Bulletin",
                    "passage": "Bearing tolerance 0.25 mm. token=secretvalue",
                    "injection_warnings": ["secretvalue"]}
        doc = {"summary_markdown": "fabrication", "citations": [
            citation, dict(citation, origin="page"), dict(citation, origin="search_snippet"),
        ]}
        raw = json.dumps(doc).encode() + b"\n"
        expected = hashlib.sha256(raw).hexdigest()
        self.assertEqual(self.cli("add", "answer", doc=raw)["input_sha256"], expected)
        hits = self.cli("search", "tolerance")["hits"]
        self.assertEqual({h["input_sha256"] for h in hits}, {expected})
        self.assertEqual({(h["locator"], h["origin"], h["injection_warning_count"]) for h in hits},
                         {("/citations/0", "unknown", 1), ("/citations/1", "page", 1),
                          ("/citations/2", "search_snippet", 1)})
        page, = self.cli("search", "tolerance", "--origin", "page", "--limit", "1")["hits"]
        self.assertEqual(page["locator"], "/citations/1")
        self.assertFalse(self.cli("search", "tolerance", "--origin", "archive")["hits"])
        for term in ("fabrication", "secretvalue"):
            self.assertFalse(self.cli("search", term)["hits"])
        with closing(sqlite3.connect(self.db)) as db:
            self.assertNotIn("secretvalue", str(db.execute("SELECT * FROM evidence").fetchall()))

    def test_citation_title_is_for_display_only(self):
        citation = {"title": "Flanged collar archive item", "url": "https://example.org/a",
                    "origin": "page", "passage": "Bearing clearance is 2 mm."}
        self.cli("add", "study", doc={"citations": [citation]})
        for term in ("flanged collar", "collar bearing"):
            self.assertFalse(self.cli("search", term)["hits"])
        hit, = self.cli("search", "bearing")["hits"]
        self.assertEqual(hit["title"], citation["title"])
        self.assertFalse(self.cli("search", "bearing", "--origin", "archive")["hits"])

    def test_research_surrogates_leave_previous_batch_intact(self):
        citation = {"title": "Manual", "url": "https://example.org/a", "passage": "keepme"}
        self.cli("add", "study", doc={"citations": [citation]})
        for bad in [
            {"hits": [], "crawled_pages": [{"final_url": citation["url"], "title": "Manual",
                "status": 200, "markdown": "\ud800", "used_archive_fallback": False}]},
            {"citations": [dict(citation, passage="clearance\ud800")]},
            {"citations": [dict(citation, title="bad\udfff")]},
            {"hits": [dict(citation, snippet="\ud800")], "crawled_pages": []},
        ]:
            self.cli("add", "study", doc=bad, ok=False)
            self.assertEqual(len(self.cli("search", "keepme")["hits"]), 1)

    def test_local_order_aliases_and_origin_rejection(self):
        self.cli("import", "memo", "--format", "notes", doc=b"clearance")
        for cmd, query, data, flag in [
            ("search", ["clearance"], None, "--o"), ("search-many", [], ["clearance"], "--or"),
        ]:
            result = self.cli(cmd, *query, "--local", flag, "index", doc=data)
            self.assertTrue((result if query else result[0])["hits"])
            self.cli(cmd, *query, "--local", "--origin", "page", doc=data, ok=False)

    def test_answer_passages_rank_above_competing_titles(self):
        items = [{"url": f"https://example.org/paper/{i}", "title": f"Actuator model {127-i}",
                  "passage": f"Calibration for actuator model {i}."} for i in range(128)]
        self.cli("add", "papers", doc={"citations": items})
        queries = [f"actuator model {i}" for i in range(0, 128, 4)]
        rows = self.cli("search-many", "--limit", "1", doc=queries)
        self.assertEqual([r["hits"][0]["locator"] for r in rows],
                         [f"/citations/{i}" for i in range(0, 128, 4)])
        self.assertFalse(any(r["more"] for r in rows))
        mixed = self.cli("search-many", "--limit", "1", doc=[queries[-1], "absentword", queries[0], queries[-1]])
        self.assertEqual(mixed, [rows[-1], dict(rows[0], hits=[]), rows[0], rows[-1]])

    def test_saved_pages_rank_within_origin_and_keep_output_bounded(self):
        pages, hits, queries = [], [], []
        for i in range(128):
            url = f"https://example.org/reference/{i}"
            topic = f"retaining clip unit {i}"
            hits.append({"url": url, "title": topic, "snippet": topic})
            pages.append({"final_url": url, "status": 200, "used_archive_fallback": False,
                          "title": "部" * 220, "markdown": "Maintenance note. " + topic})
            if i % 4 == 0:
                queries.append(topic)
        self.cli("add", "manual", doc={"hits": hits, "crawled_pages": pages})
        rows = self.cli("search-many", "--origin", "page", "--limit", "1", doc=queries)
        self.assertEqual([row["hits"][0]["locator"] for row in rows],
                         [f"/crawled_pages/{i}" for i in range(0, 128, 4)])
        wide = self.cli("search", "retaining", "--limit", "20", "--origin", "page")
        self.assertTrue(wide["more"])
        self.assertTrue(0 < len(wide["hits"]) < 20)

    def test_research_origins_agree_with_record_kind(self):
        hit = {"url": "https://example.org/a", "title": "Guide", "snippet": "cable",
               "origin": "search_snippet"}
        page = {"title": "Guide", "final_url": hit["url"], "status": 200, "markdown": "cable",
                "used_archive_fallback": False, "origin": "page"}
        archived = dict(page, used_archive_fallback=True, origin="archive")
        doc = {"hits": [hit], "crawled_pages": [page, archived]}
        receipt = self.cli("add", "study", doc=doc)
        for origin, pointer in [("page", "/crawled_pages/0"), ("archive", "/crawled_pages/1"),
                                ("search_snippet", "/hits/0")]:
            hits = self.cli("search", "cable", "--origin", origin)["hits"]
            self.assertEqual([r["locator"] for r in hits], [pointer])
            self.assertEqual(hits[0]["input_sha256"], receipt["input_sha256"])

    @unittest.skipUnless(os.name == "posix", "Unix pipe readiness")
    def test_embedded_stream_replies_before_eof(self):
        import select
        import time
        binary = tool.resolve().parents[1] / "target/debug/lss"
        if not binary.is_file():
            self.skipTest("Build lss first")
        self.cli("import", "local", "--format", "notes", doc=b"hydraulic pump")
        with subprocess.Popen([binary, "local", "evidence", "--db", self.db, "search-stream"],
                              cwd=self.db.parent, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              bufsize=0) as proc:
            try:
                for query, count in [("hydraulic", 1), ("absentword", 0)]:
                    proc.stdin.write(json.dumps({"query": query}).encode() + b"\n")
                    reply = b""
                    deadline = time.monotonic() + 5
                    while not reply.endswith(b"\n"):
                        remaining = deadline - time.monotonic()
                        self.assertGreater(remaining, 0)
                        self.assertTrue(select.select([proc.stdout], [], [], remaining)[0])
                        chunk = proc.stdout.read(16384)
                        self.assertTrue(chunk)
                        reply += chunk
                        self.assertLessEqual(len(reply), 16384)
                    self.assertEqual(len(json.loads(reply)["hits"]), count)
                proc.stdin.close()
                self.assertEqual(proc.wait(timeout=5), 0)
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)

    def test_readme_uses_new_directory_even_with_cdpath(self):
        readme = (tool.resolve().parents[1] / "README.md").read_text(encoding="utf-8")
        setup = readme.split("### Find a passage and keep its source", 1)[1].split("cat > manual.json", 1)[0]
        self.assertTrue(setup.rstrip().endswith("mkdir study\ncd ./study"))

    def test_invalid_evidence_cannot_replace_a_batch(self):
        good = {"title": "Manual", "url": "https://example.org/a", "passage": "keepme"}
        page = {"title": "Manual", "final_url": good["url"], "status": 200,
                "used_archive_fallback": False, "markdown": "replacement"}
        hit = {"title": "Manual", "url": good["url"], "snippet": "replacement"}
        saved = self.cli("add", "study", doc={"citations": [good]})
        for bad in [
            {"hits": [], "citations": []}, {"citations": [], "crawled_pages": []},
            {"crawled_pages": []}, {"hits": [], "crawled_pages": {}},
            {"citations": [dict(good, passage="replacement"), dict(good, origin="verified")]},
            {"hits": [hit, dict(hit, origin="unknown")], "crawled_pages": []},
            {"hits": [hit], "crawled_pages": [dict(page, origin="archive")]},
            {"hits": [], "crawled_pages": [dict(page, used_archive_fallback=True, origin="page")]},
            {"hits": [], "crawled_pages": [dict(page, status=404, origin=None)]},
            {"citations": [dict(good, injection_warnings=[False])]},
            {"citations": [dict(good, url=good["url"] + "?token=secretvalue")]},
            {"citations": [dict(good, passage=" ")]},
            {"hits": [], "crawled_pages": [page, dict(page, used_archive_fallback=1)]},
            {"hits": [], "crawled_pages": [dict(page, status=True)]},
            {"hits": [], "crawled_pages": [dict(page, final_url="file:///secretvalue")]},
            b'{"citations":[],"citations":[]}',
        ]:
            self.cli("add", "study", doc=bad, ok=False)
            kept, dropped = self.cli("search-many", doc=["keepme", "replacement"])
            self.assertEqual([r["input_sha256"] for r in kept["hits"]], [saved["input_sha256"]])
            self.assertEqual(dropped["hits"], [])

    def test_trials_capture(self):
        import hashlib
        raw = json.dumps({"studies": [self.study(), self.study(2, "Other")],
                          "nextPageToken": "sentineltoken"}).encode()
        stats = self.cli("import", "public", "--format", "trials", doc=raw)
        self.assertTrue(stats["more"])
        self.assertEqual(stats["studies"], 2)
        self.assertEqual(stats["input_sha256"], hashlib.sha256(raw).hexdigest())
        self.assertRegex(stats["imported_at"], r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$")
        args = ["--local", "--source", "trials"]
        out = self.cli("search", "étoile", *args, "--lead-sponsor")
        self.assertEqual(len(out["hits"]), 1)
        row = out["hits"][0]
        self.assertEqual(row["locator"], "/protocolSection/sponsorCollaboratorsModule/leadSponsor/name")
        self.assertEqual(row["url"], "https://clinicaltrials.gov/study/NCT00000001")
        self.assertEqual(row["last_update_posted"], "2024-02-29")
        for key in ("input_sha256", "imported_at"):
            self.assertEqual(row[key], stats[key])
        hits = self.cli("search", "Questionnaire", *args)["hits"]
        self.assertEqual(len(hits), 2)
        self.assertEqual(hits[0]["locator"], "/protocolSection/outcomesModule/primaryOutcomes/0/description")
        for marker in (b"secretvalue", b"sentineltoken"):
            self.assertNotIn(marker, self.db.read_bytes())
            self.assertNotIn(marker, json.dumps([stats, out, hits]).encode())
        self.assertFalse(self.cli("import", "public", "--format", "trials", doc=self.study())["more"])
        self.assertEqual(len(self.cli("search", "Sample", *args)["hits"]), 1)

    def test_trials_private_text(self):
        doc = self.study()
        protocol = doc["protocolSection"]
        protocol["conditionsModule"]["conditions"] = [
            "Sample <contactmarker+study@example.org> mailto:mailmarker@example.org score",
            "Sample MAILTO:recipientmarker%40example.org?subject=hidden score",
        ]
        outcomes = protocol["outcomesModule"]["primaryOutcomes"]
        outcomes[0]["description"] = "Questionnaire client_secret=secretvalue"
        outcomes[0]["measure"] = 'Questionnaire "oauth-clientSecret": "othermarker"'
        stats = self.cli("import", "snapshot", "--format", "trials", doc=doc)
        def hits(query):
            return self.cli("search", query, "--local", "--source", "trials")["hits"]
        contacts = hits("Sample score")
        outcomes = hits("Questionnaire")
        self.assertEqual((len(contacts), len(outcomes)), (2, 2))
        for marker in (b"contactmarker", b"mailmarker", b"recipientmarker", b"secretvalue", b"othermarker"):
            with self.subTest(marker=marker):
                self.assertFalse(marker in json.dumps([stats, contacts, outcomes]).encode())
                self.assertFalse(marker in self.db.read_bytes())

    def test_trial_filters_in_stream(self):
        self.cli("import", "studies", "--format", "trials", doc=self.study())
        req = dict(query="Étoile", source="trials", lead_sponsor=True)
        messages = [dict(req, lead_sponsor="true"), dict(req, source="notes"), req, dict(req, lead_sponsor=False)]
        result = subprocess.run([sys.executable, "-I", tool, "--db", self.db, "search-stream"],
                                input=b"".join(json.dumps(q).encode() + b"\n" for q in messages),
                                capture_output=True, check=True, timeout=5)
        one, two, scoped, all_fields = map(json.loads, result.stdout.splitlines())
        self.assertEqual(one["error"], "invalid_request")
        self.assertEqual(two, one)
        self.assertEqual(len(scoped["hits"]), 1)
        self.assertEqual(len(all_fields["hits"]), 2)

    def test_trials_locate_identity_and_posting(self):
        self.cli("import", "snapshot", "--format", "trials", doc=self.study())
        for query, path in (
            ("NCT00000001", "identificationModule/nctId"),
            ("2024-02-29", "statusModule/lastUpdatePostDateStruct/date"),
        ):
            hits = self.cli("search", query, "--local", "--source", "trials")["hits"]
            self.assertEqual([h["locator"] for h in hits], ["/protocolSection/" + path])
            self.assertEqual(hits[0]["title"], "NCT00000001")

    def test_trials_input_limits(self):
        args = ["import", "sample", "--format", "trials"]
        rows = [self.study(i) for i in range(1, 1001)]
        self.assertEqual(self.cli(*args, doc={"studies": rows})["studies"], 1000)
        self.cli(*args, doc={"studies": rows + [self.study(1001)]}, ok=False)
        study = self.study()
        field = study["protocolSection"]["conditionsModule"]["conditions"]
        field[:] = ["example"] * 19992  # Eight other fields in the fixture.
        self.assertEqual(self.cli(*args, doc=study)["indexed"], 20000)
        field.append("overflow")
        self.cli(*args, doc=study, ok=False)

    def test_trials_reject_batch(self):
        args = ["import", "public", "--format", "trials"]
        prior = self.study()
        digest = self.cli(*args, doc=prior)["input_sha256"]
        invalid = self.study(2)
        invalid["protocolSection"]["statusModule"]["lastUpdatePostDateStruct"]["date"] = "2025-02-29"
        bad_id = self.study(2)
        bad_id["protocolSection"]["identificationModule"]["nctId"] = "NCT00000002?secretvalue"
        for bad in ({"studies": [prior, prior]}, {"studies": [self.study(3), invalid]}, bad_id,
                    dict(prior, studies=[prior]), {"studies": []}, self.study(3, ""), self.study(0),
                    dict(prior, error="secretvalue"), {"studies": [prior], "totalCount": 1, "nextPageToken": "a"},
                    dict(prior, hasResults=1), dict(prior, resultsSection=[]), self.study(4, "Ac\ud800me"),
                    {"studies": [prior], "nextPageToken": []}, {"studies": [prior], "nextPageToken": "\ud800"},
                    b'{"studies":[],"studies":[' + json.dumps(prior).encode() + b']}'):
            self.cli(*args, doc=bad, ok=False)
            hit, = self.cli("search", "Example", "--local")["hits"]
            self.assertEqual(hit["input_sha256"], digest)
            self.assertEqual(hit["url"], "https://clinicaltrials.gov/study/NCT00000001")

    def test_citations_and_literal_query(self):
        self.cli("add", "lecture", doc=clip)
        self.cli("add", "discussion", doc=thread)
        results = self.cli("search", "piano hammer")["hits"]
        self.assertEqual({r["url"] for r in results}, {link + "&t=2s", post + "_/c1/"})
        self.assertEqual(
            self.cli("search", "piano hammer", "--phrase")["hits"][0]["locator"], "2345-3250 ms"
        )
        self.assertEqual(len(self.cli("search", "piano hammer", "--phrase")["hits"]), 1)
        self.assertEqual(len(self.cli("search", "piano", "--source", "youtube")["hits"]), 1)
        self.assertEqual(self.cli("search", "piano OR action")["hits"], [])

    def test_long_comment_id_survives_thread_and_link_import(self):
        cid = "c123456789012"
        doc = dict(thread, comments=[dict(id=cid, body="mallet")])
        self.cli("add", "thread", doc=doc)
        url = post + "_/" + cid + "/"
        self.cli("add", "links", doc=dict(hits=[dict(title="damper", url=url, snippet="felt")]))
        for term in ("mallet", "damper"):
            self.assertEqual(self.cli("search", term)["hits"][0]["url"], url)
        for invalid in ("../" + cid, cid + "abcd"):
            doc["comments"][0]["id"] = invalid
            self.cli("add", "thread", doc=doc, ok=False)
        self.assertTrue(self.cli("search", "mallet")["hits"])

    def test_atomic_replacement_and_deduplication(self):
        for name in ("copy", "original"):
            self.cli("add", name, doc=clip)
        self.assertEqual(len(self.cli("search", "hammer")["hits"]), 1)
        self.cli("add", "copy", doc={"hits": []})
        self.cli(
            "add",
            "original",
            doc={"hits": [{"url": post, "title": "stray", "snippet": "bad"}, {}]},
            ok=False,
        )
        self.assertFalse(self.cli("search", "stray")["hits"])
        self.assertEqual(self.cli("search", "hammer")["hits"][0]["batch"], "original")
        self.cli("add", "original", doc={"hits": []})
        self.assertFalse(self.cli("search", "hammer")["hits"])

    def test_bounds_and_sensitive_input(self):
        rows = [
            dict(
                title="music",
                snippet="piano " + ("音" * 490) + " password=secretvalue",
                url=f"https://example.org/{n}",
            )
            for n in range(25)
        ]
        self.cli("add", "sample", doc={"hits": rows})
        result = self.cli("search", "piano", "--limit", "20")
        self.assertTrue(result["more"])
        self.assertTrue(result["hits"])
        self.assertNotIn(b"secretvalue", self.db.read_bytes())
        for url in ["https://a:secretvalue@example.org/", "https://example.org/?secret=secretvalue"]:
            self.cli("add", "sample", doc={"hits": [dict(rows[0], url=url)]}, ok=False)
        self.cli("add", "sample", doc={"hits": [], "extra": "z" * (8 * 1024 * 1024)}, ok=False)
        self.assertTrue(self.cli("search", "piano")["hits"])

    def test_refresh_and_multiline_redaction(self):
        page = dict(
            status=200,
            title="Guide",
            final_url="https://example.org/guides/tokenization",
            markdown='{"password":\n "secretvalue"}\n[repair](/part?utm_source=campaign&gclid=12345)\n'
            + "x" * 600
            + " piano",
        )
        self.cli("add", "site", doc=page)
        for value in (float("nan"), float("inf"), float("-inf")):
            self.cli("add", "site", doc={"hits": [], "extra": value}, ok=False)
        self.cli("add", "site", doc=dict(page, status=200.5), ok=False)
        self.assertIn("[piano]", self.cli("search", "piano")["hits"][0]["excerpt"])
        for term in (b"secretvalue", b"utm_source", b"gclid", b"campaign"):
            self.assertNotIn(term, self.db.read_bytes())

    def load(self, fmt, raw, batch="tree", ok=True):
        return self.cli("import", batch, "--format", fmt, doc=raw, ok=ok)

    def test_page_citations_preserve_physical_locations(self):
        data = "\ufeff\fThe lunar\r\nsurface.\f \r\n\fÉva visits the lunar\nsurface in May.\f"
        self.assertEqual(self.load("pages", data.encode()), {"indexed": 2, "pages": 4})
        self.load("notes", b"lunar surface", "notes")
        self.load("pages", b"lunar surface", "other")
        opts = ["--local", "--source", "pages", "--batch", "tree"]
        first, missing = self.cli("search-many", *opts, "--phrase", "--order", "index",
                                  doc=["lunar surface", "surface Eva"])
        self.assertEqual([h["locator"] for h in first["hits"]], ["page 2", "page 4"])
        self.assertEqual(missing["hits"], [])
        self.assertFalse(self.cli("search", "surface Eva", *opts, "--near", "0")["hits"])
        hit, = self.cli("search", "Eva lunar", *opts, "--near", "2")["hits"]
        self.assertEqual(hit, self.cli("search", "Eva lunar", *opts, "--near", "2",
                                       "--order", "index")["hits"][0])
        self.assertIn("[Éva]", hit["excerpt"])
        page = self.cli("show-page", hit["page_ref"])
        self.assertEqual(page, dict(safety_notice=first["safety_notice"], batch="tree",
                                    locator="page 4", record="Éva visits the lunar surface in May."))
        self.assertNotIn("page_ref", self.cli("search", "--local", "--source", "notes",
                                             "surface")["hits"][0])

    def test_page_ref_fails_closed_on_replacement(self):
        def resolve(ref):
            return self.cli("show-page", ref)["record"]
        self.load("pages", b"alpha")
        ref = self.cli("search", "alpha", "--local")["hits"][0]["page_ref"]
        for bad in ["secretvalue", "0." + "a" * 64, f"{2**63}." + "b" * 64, ref + "x"]:
            self.cli("show-page", bad, ok=False)
        for fmt, text in [("pages", b"changed"), ("pages", b"\falpha"), ("notes", b"alpha")]:
            self.load(fmt, text)
            self.assertIsNone(resolve(ref))
        import runpy
        page_ref = runpy.run_path(str(tool))["page_ref"]
        self.assertIsNone(resolve(page_ref(1, ("tree", "line 1", "alpha"))))
        self.assertIsNone(resolve(page_ref(2, ("tree", "page 1", "alpha"))))
        self.db = self.db.with_name("other.db")
        self.load("pages", b"alpha", "different")
        self.assertIsNone(resolve(ref))
        self.db = self.db.with_name("public.db")
        self.cli("add", "public", doc=clip)
        self.cli("show-page", ref, ok=False)
        self.load("pages", b"alpha", ok=False)
        self.cli("search", "--source", "pages", "alpha", ok=False)

    def test_page_redaction_bounds_and_atomicity(self):
        self.load("pages", b"password:\r\n\f\fsecretvalue\nalpha\nBearer\nsecretvalue\fomega")
        self.assertNotIn(b"secretvalue", self.db.read_bytes())
        for query, locator in [("alpha", "page 3"), ("omega", "page 4")]:
            self.assertEqual(self.cli("search", query, "--local")["hits"][0]["locator"], locator)
        full = b"alpha" + b'"' * 6140
        loaded = self.load("pages", b"\f" * 19999 + full + b"\f")
        self.assertEqual(loaded, dict(pages=20000, indexed=1))
        ref = self.cli("search", "alpha", "--local")["hits"][0]["page_ref"]
        for bad in [b"\f" * 20000 + b"x", b"x\n\f" + full + b'"', b"\f \f", b"x\0",
                    b"\xff", b"%PDF-1.7\n", b"x" + b" " * (8 * 1024 * 1024)]:
            self.load("pages", bad, ok=False)
        self.assertEqual(self.cli("show-page", ref)["record"], full.decode())

    def test_wrapped_authorization_values_never_reach_citations(self):
        for gap, page in [(b"\n", 1), (b"\r\n", 1), (b"\f", 2), (b"\n\f\f\n", 3)]:
            data = b"Authorization: Bearer" + gap + b"secretvalue\nlandmark"
            self.load("pages", data)
            self.assertNotIn(b"secretvalue", self.db.read_bytes())
            self.assertFalse(self.cli("search", "--local", "secretvalue")["hits"])
            hit, = self.cli("search", "--local", "landmark")["hits"]
            self.assertEqual(hit["locator"], f"page {page}")
            self.assertNotIn("secretvalue", hit["excerpt"])
            self.assertNotIn("secretvalue", self.cli("show-page", hit["page_ref"])["record"])
            self.load("pages", data.replace(b"secretvalue", b"alternate"))
            self.assertIsNotNone(self.cli("show-page", hit["page_ref"])["record"])

    def test_query_string_mask_handles_repeated_question_marks(self):
        self.load("pages", b"landmark ??keep ?outer?inner=secretvalue] tail")
        self.load("pages", b"?" * (1024 * 1024), ok=False)
        hit, = self.cli("search", "--local", "landmark")["hits"]
        page = self.cli("show-page", hit["page_ref"])
        self.assertEqual(page["record"], "landmark ??keep [link]] tail")
        self.assertNotIn(b"secretvalue", self.db.read_bytes())

    def test_overlapping_and_quoted_page_fields(self):
        for label in [b'password: "', b"token='", b'password: first token:',
                      b"cookie: first secret: second Authorization: Basic", b"Bearer token: '"]:
            for gap in [b"\f", b" \r\n", b"\n\f\f\n"]:
                data = label + gap + b'secretvalue"\nlandmark'
                self.load("pages", data)
                self.assertNotIn(b"secretvalue", self.db.read_bytes())
                self.assertFalse(self.cli("search", "--local", "secretvalue")["hits"])
                hit, = self.cli("search", "--local", "landmark")["hits"]
                self.assertEqual(hit["locator"], "page " + str(1 + gap.count(b"\f")))
                self.assertNotIn("secretvalue", self.cli("show-page", hit["page_ref"])["record"])
                self.load("pages", data.replace(b"secretvalue", b"another"))
                self.assertIsNotNone(self.cli("show-page", hit["page_ref"])["record"])
        self.load("notes", b"Authorization: Basic\nlandmark")
        self.assertEqual(self.cli("search", "--local", "landmark")["hits"][0]["locator"], "line 2")

    def test_page_stream_and_indexed_reopening(self):
        import runpy
        self.load("pages", b"ordinary\f" * 10000 + b"needle\nhere\fneedle\nthere")
        query = dict(query="needle", order="index", limit=1, source="pages")
        proc = subprocess.run([sys.executable, "-I", tool, "--db", self.db, "search-stream"],
                              input=b"".join(json.dumps(q).encode() + b"\n" for q in
                                             [query, dict(query, after=10001)]),
                              capture_output=True, timeout=5, check=True)
        first, last = map(json.loads, proc.stdout.splitlines())
        self.assertEqual(first["next_after"], 10001)
        self.assertFalse(last["more"])
        last_hit, = last["hits"]
        self.assertEqual(last_hit["locator"], "page 10002")
        self.assertEqual(self.cli("show-page", last_hit["page_ref"])["record"], "needle there")
        with closing(sqlite3.connect(self.db)) as db:
            ticks = []
            db.set_progress_handler(lambda: ticks.append(1), 100)
            read = runpy.run_path(str(tool))["read_page"]
            self.assertEqual(read(db, 10002, last_hit["page_ref"])["record"], "needle there")
            self.assertLess(len(ticks), 20)
            db.execute("SELECT body FROM evidence WHERE locator='page 10002'").fetchall()
            self.assertGreater(len(ticks), 100)

    def test_page_references_fit_the_stream_budget(self):
        text = "needle " + "雪" * 4092
        self.load("pages", ((text + "\f") * 20).encode(), "x" * 48)
        query = dict(query="needle", limit=20, order="index")
        found = []
        while True:
            result = self.cli("search-stream", doc=json.dumps(query).encode() + b"\n")
            self.assertTrue(result["hits"])
            self.assertLess(len(result["hits"]), 20)
            found.extend(h["locator"] for h in result["hits"])
            self.assertLessEqual(len(found), 20)
            if not result["more"]:
                break
            query["after"] = result["next_after"]
        self.assertEqual(found, [f"page {n}" for n in range(1, 21)])
        request = {"page_ref": result["hits"][-1]["page_ref"]}
        page = self.cli("search-stream", doc=json.dumps(request).encode() + b"\n")
        self.assertEqual((page["record"], page["locator"]), (text, "page 20"))

    def test_follow_unique_tree_references(self):
        tree = b"""0 HEAD
1 GEDC
2 VERS 7.0
0 @I1@ INDI
1 NAME Ada /Example/
1 FAMC @F1@
0 @I10@ INDI
1 NAME Not Ada
0 @F1@ FAM
1 CHIL @I1@
1 SOUR @S1@
2 PAGE Folio 42
0 @S1@ SOUR
1 TITL Parish volume
1 NOTE @N1@
0 @M1@ OBJE
1 FILE https://example.org/secretvalue
0 TRLR
"""
        self.assertEqual(self.load("gedcom", tree)["indexed"], 4)
        self.load("gedcom", tree.replace(b"Ada", b"Beth"), "second")
        hit = self.cli("search", "Ada Example", "--local")["hits"][0]
        self.assertEqual((hit["batch"], hit["locator"]), ("tree", "@I1@"))
        def show(key, batch="tree"):
            return self.cli("show", batch, key)["record"]
        self.assertEqual(show("@I1@"), "0 @I1@ INDI\n1 NAME Ada /Example/\n1 FAMC @F1@")
        self.assertIn("Beth", show("@I1@", "second"))
        self.assertIn("1 SOUR @S1@\n2 PAGE Folio 42", show("@F1@"))
        self.assertIn("Parish volume", show("@S1@"))
        self.assertIsNone(show("@N1@"))
        self.assertIsNone(show("@M1@"))
        self.assertNotIn(b"secretvalue", self.db.read_bytes())
        for bad in [tree[:-7], tree + b"secretvalue", tree.replace(b"@I10@", b"@I1@"),
                    tree.replace(b"1 NAME", b"3 NAME"), tree.replace(b"0 HEAD", b"")]:
            self.load("gedcom", bad, ok=False)
        self.assertIn("Ada", show("@I1@"))

    def test_lines_and_separate_local_files(self):
        for batch in ["a", "b"]:
            self.load("notes", "\nLéon Łódź\n".encode(), batch)
        self.load("csv", b'Name,Note,password\r\nLeon,"one, two\nthree",secretvalue\r\nJane,other,none')
        hits = self.cli("search", "--local", "Leon")["hits"]
        self.assertEqual({(h["batch"], h["locator"]) for h in hits},
                         {("a", "line 2"), ("b", "line 2"), ("tree", "lines 2-3")})
        self.assertTrue(all(h["url"] is None for h in hits))
        self.assertEqual(self.cli("search", "--local", "Jane")["hits"][0]["locator"], "line 4")
        self.assertNotIn(b"secretvalue", self.db.read_bytes())
        self.load("notes", b"replacement", "b")
        self.assertFalse(self.cli("search", "--local", "--batch", "b", "Leon")["hits"])
        self.assertEqual(len(self.cli("search", "--local", "--source", "notes", "Łódź")["hits"]), 1)
        self.cli("search", "Leon", ok=False)
        self.cli("add", "b", doc=clip, ok=False)
        if os.name == "posix":
            self.assertFalse(self.db.stat().st_mode & 0o077)
            self.db.chmod(0o644)
            self.cli("search", "--local", "Jane", ok=False)
        self.db = self.db.with_name("public.db")
        self.cli("add", "a", doc=clip)
        self.load("notes", b"secretvalue", ok=False)
        self.cli("search", "--local", "piano", ok=False)
        self.cli("show", "a", "@I1@", ok=False)

    def abort_on_fail(self):
        with closing(sqlite3.connect(self.db)) as db, db:
            db.execute("""CREATE TRIGGER fail_insert BEFORE INSERT ON evidence_content
                          WHEN NEW.c3='fail' BEGIN SELECT RAISE(ABORT, 'secretvalue'); END""")

    def test_local_bounds_and_transaction_rollback(self):
        self.load("notes", b"old record")
        for bad in [b"", b"x\n", b"x,Y\nz", b"a,A\n1,2", b"x,\ny,z", b'x\n"open', b"\xff", b"x\n\0"]:
            self.load("csv", bad, ok=False)
        self.abort_on_fail()
        self.load("notes", b"inserted\nfail", ok=False)
        self.assertTrue(self.cli("search", "--local", "old")["hits"])
        self.assertFalse(self.cli("search", "--local", "inserted")["hits"])
        self.load("notes", b"x\n" * 20000)
        self.load("notes", b"x\n" * 20001, ok=False)
        self.load("notes", b"x" * 12285)
        self.load("notes", b"x" * 12286, ok=False)
        for n in [128, 129]:
            self.load("csv", (",".join(map(str, range(n))) + "\n" + ",".join(["a"] * n)).encode(), ok=n == 128)
        for n in [2048, 2049]:
            self.load("csv", b"x" * n + b"\ny", ok=n == 2048)
        self.load("csv", b"x" * 2048 + b"\n" + b"y\n" * 8200, ok=False)

    def test_reject_malformed_exports_without_overwriting(self):
        self.load("csv", b'Name,Text\nAda,"a ""quoted""\nword"')
        for bad in [b'name\nstray"quote', b'na"me\nword', b'x\n"close"extra']:
            self.load("csv", bad, ok=False)
        self.assertEqual(self.cli("search", "--local", "quoted")["hits"][0]["locator"], "lines 2-3")
        tree = b"0 HEAD\n0 @www.example@ INDI\n1 NAME Ada\n0 @F@ FAM\n1 CHIL @www.example@\n0 TRLR"
        self.load("gedcom", tree)
        for bad in [tree.replace(b"0 @F@", b"00 @F@"), tree.replace(b"1 NAME", b"01 NAME")]:
            self.load("gedcom", bad, ok=False)
        self.assertIn("CHIL @www.example@", self.cli("show", "tree", "@F@")["record"])
        self.assertIn("NAME Ada", self.cli("show", "tree", "@www.example@")["record"])

    def test_redact_across_note_lines_and_on_parser_errors(self):
        self.load("notes", b'password:\r\nsecretvalue\r\n"token":\n\nsecretvalue\nlandmark')
        self.assertNotIn(b"secretvalue", self.db.read_bytes())
        self.assertEqual(self.cli("search", "--local", "secretvalue")["hits"], [])
        self.assertEqual(self.cli("search", "--local", "landmark")["hits"][0]["locator"], "line 6")
        self.cli("import", "a", "--format", "secretvalue", ok=False)
        for option in ["--source", "--limit"]:
            self.cli("search", "a", option, "secretvalue", ok=False)
        self.db = self.db.with_name("public.db")
        self.cli("add", "a", doc=clip)
        self.assertTrue(self.cli("search", "hammer", "--l", "1")["hits"])

    def test_csv_private_column_with_punctuation(self):
        for header in ["Password", "Password:", "API_KEY =", "Authorization:", "access_token"]:
            self.load("csv", f"Name,{header}\nAda,secretvalue\n".encode())
            self.assertTrue(self.cli("search", "--local", "Ada")["hits"])
            self.assertFalse(self.cli("search", "--local", "secretvalue")["hits"])
            self.assertNotIn(b"secretvalue", self.db.read_bytes())

    def test_library_unicode_separators_never_start_a_new_field(self):
        renderer = tool.with_name("lss-library")
        for separator in ("\u2028", "\u2029", "\x85"):
            record = f"0 @I@ INDI\n1 NOTE text{separator}1 NAME Not a name\n1 NAME Original"
            reply = dict(batch="tree", locator="@I@", record=record, linked=[], more=False)
            for flags in ([], ["--json"]):
                out = subprocess.check_output([sys.executable, "-I", renderer, *flags],
                                              input=json.dumps(reply).encode(), timeout=5)
                self.assertIn(b"Original", out)
                self.assertNotIn(b"Not a name", out)

    def test_library_views(self):
        renderer = tool.with_name("lss-library")

        def render(data, *options, ok=True):
            raw = data if isinstance(data, bytes) else json.dumps(data).encode()
            proc = subprocess.run([sys.executable, "-I", renderer, *options], input=raw,
                                  capture_output=True, timeout=5)
            if not ok:
                self.assertNotEqual(proc.returncode, 0)
                self.assertEqual(proc.stdout, b"")
                self.assertEqual(proc.stderr, b"Check the local evidence reply and title.\n")
            else:
                self.assertEqual(proc.returncode, 0, proc.stderr)
                self.assertNotIn(b"private-sentinel", proc.stdout)
            return proc.stdout

        self.load("gedcom", b"""0 HEAD
0 @I@ INDI
1 NAME Ada /Example/
2 CONT private-sentinel
1 NAME private-sentinel
1 NOTE private-sentinel
1 FAMC @F@
0 @F@ FAM
1 HUSB @M@
1 CHIL @I@
0 TRLR
""")
        tree = self.cli("show", "tree", "@I@", "--relatives")
        tree["more"] = True
        model = json.loads(render(tree, "--json"))
        self.assertTrue(model["more"])
        self.assertEqual(model["items"][0]["name"], "Ada Example")
        self.assertTrue(model["items"][2]["missing"])
        self.assertEqual(model["items"][2]["parent"], "@F@")
        page = render(tree)
        self.assertIn(b'li li:not(:last-child):after{top:36px;bottom:0}', page)
        self.assertNotIn(b'li li:after{top:36px;bottom:0}', page)
        self.assertIn(b'<article class="family"><small>FAMC ', page)
        self.assertEqual(page.count(b'fit-content(32%)'), 2)
        for token in (b"Partial view", b"Ada Example", b"Unresolved link", b"FAMC", b"@M@"):
            self.assertIn(token, page)
        self.load("notes", b"Field <script>test</script>\n", "notes")
        reply = self.cli("search", "Field", "--local")
        page = render(reply, "--palette", "blue", "--title", "<img>")
        self.assertIn(b"&lt;script&gt;", page)
        self.assertIn(b"&lt;img&gt;", page)
        self.assertNotIn(b"<script", page)
        self.assertEqual(json.loads(render(reply, "--json"))["items"][0]["batch"], "notes")
        family = self.cli("show", "tree", "@F@", "--relatives")
        self.assertEqual(json.loads(render(family, "--json"))["items"][-1]["tag"], "CHIL")
        full = json.dumps(reply).encode().ljust(262144)
        for options in [(), ("--json",)]:
            render(full, *options)
            note = dict(tree, record=tree["record"] + "\n1 NOTE text\u20281 FAMS @nested@")
            self.assertNotIn(b"@nested@", render(note, *options))
            render(reply, *options, "--title", "x" * 120 + " ", ok=False)
            for bad in [dict(tree, record="0 @I@ INDI\n1 NAME Ada"),
                        full + b" ", dict(reply, hits=reply["hits"] * 21),
                        dict(tree, record="0 @I@ INDI\n0 @J@ INDI\n1 FAMC @F@"),
                        dict(tree, record="0 @I@ INDI\n1 NAME Ada\r1 NOTE private-sentinel\n1 FAMC @F@"),
                        dict(tree, linked=[], record="0 @I@ INDI\n0 @J@ INDI\n1 NAME private-sentinel"),
                        b"\xff", b'{"hits":[],"hits":[],"more":false}', b" " * 262145,
                        dict(reply, hits=reply["hits"] + [{"title": "private-sentinel"}]),
                        dict(tree, linked=tree["linked"] * 2),
                        dict(tree, linked=[dict(tree["linked"][0], tag="CHIL")]),
                        dict(tree, linked=list(reversed(tree["linked"])))]:
                render(bad, *options, ok=False)

    def test_gedcom_redacts_continued_values_as_one_field(self):
        for value in [b"password:\n1 CONT secretvalue", b"pass\n1 CONC word: secretvalue",
                      b"token=abc\n1 CONC secretvalue", b"bearer\n1 CONT secretvalue"]:
            self.load("gedcom", b"0 HEAD\n0 @N1@ NOTE " + value + b"\n1 SOUR @S1@\n0 TRLR")
            record = self.cli("show", "tree", "@N1@")["record"]
            self.assertIn("1 SOUR @S1@", record)
            self.assertNotIn("secretvalue", record)
            self.assertFalse(self.cli("search", "--local", "secretvalue")["hits"])
            self.assertNotIn(b"secretvalue", self.db.read_bytes())

    def test_nested_header_and_trailer_abort_replacement(self):
        tree = b"0 HEAD\n0 @I1@ INDI\n1 NAME Ada\n0 TRLR"
        self.load("gedcom", tree)
        for bad in [b"1 HEAD", b"1 TRLR", b"1 TRLR abc", b"1 HEAD\n2 VERS 7.0"]:
            self.load("gedcom", tree.replace(b"1 NAME Ada", bad), ok=False)
            self.assertIn("NAME Ada", self.cli("show", "tree", "@I1@")["record"])

    def test_relatives_are_explicit_typed_and_batch_local(self):
        raw = """0 HEAD
0 @I@ INDI
1 FAMC @F@
1 FAMS @F@
1 NOTE @N@
1 CHIL @decoy@
2 FAMS @nested@
1 NOTE text\u20281 FAMS @nested@
0 @F@ FAM
1 CHIL @I@
1 HUSB @P@
1 WIFE @Q@
1 CHIL @sibling@
1 CHIL @missing@
1 CHIL @N@
1 NOTE "1 CHIL @decoy@"
1 FAMS @nested@
0 @P@ INDI
1 NAME First
1 FAMC @G@
0 @Q@ INDI
1 NAME Second
0 @sibling@ INDI
1 NAME Third
0 @G@ FAM
1 CHIL @P@
0 @N@ NOTE No family here
1 CHIL @decoy@
0 @decoy@ INDI
1 NAME Unrelated
0 @nested@ FAM
1 CHIL @decoy@
0 TRLR"""
        self.load("gedcom", raw.encode())
        self.load("gedcom", raw.replace("First", "Wrong").replace("@decoy@", "@missing@").encode(), "other")
        def people(key):
            return self.cli("show", "tree", key, "--relatives")
        result = people("@I@")
        for options in [(), ("--json",)]:
            page = subprocess.check_output([sys.executable, "-I", tool.with_name("lss-library"), *options],
                                           input=json.dumps(result).encode(), timeout=5)
            self.assertNotIn(b"@nested@", page)
            self.assertIn(b"First", page)
        self.assertTrue(result["more"])
        links = result["linked"]
        self.assertEqual([(r["from"], r["tag"], r["locator"]) for r in links],
                         [("@I@", "FAMC", "@F@"), ("@F@", "HUSB", "@P@"), ("@F@", "WIFE", "@Q@"),
                          ("@F@", "CHIL", "@sibling@"), ("@F@", "CHIL", "@missing@"),
                          ("@F@", "CHIL", "@N@")])
        self.assertIn("NAME First", links[1]["record"])
        self.assertEqual([r["record"] for r in links[-2:]], [None, None])
        family = people("@F@")
        self.assertFalse(family["more"])
        self.assertEqual([r["locator"] for r in family["linked"]],
                         ["@I@", "@P@", "@Q@", "@sibling@", "@missing@", "@N@", "@G@"])
        self.assertEqual(family["linked"][-1]["from"], "@P@")
        self.assertEqual(people("@N@")["linked"], [])
        self.assertEqual(people("@absent@")["linked"], [])
        self.assertNotIn("linked", self.cli("show", "tree", "@I@"))
        self.assertNotIn("NAME First", json.dumps(self.cli("show", "tree", "@I@", "--follow")))
        self.cli("show", "tree", "@I@", "--follow", "--relatives", ok=False)

    def test_void_link_never_resolves_to_a_person(self):
        tree = b"0 HEAD\n0 @F@ FAM\n1 CHIL @VOID@\n0 @VOID@ INDI\n1 NAME Unrelated\n0 TRLR"
        self.load("gedcom", tree)
        item, = self.cli("show", "tree", "@F@", "--relatives")["linked"]
        self.assertIsNone(item["record"])

    def test_relatives_require_exact_original_pointers(self):
        raw = "0 HEAD\n0 @F@ FAM\n1 CHIL @I\u200b1@\n0 @I1@ INDI\n1 NAME Unrelated\n0 TRLR"
        self.load("gedcom", raw.encode())
        self.assertEqual(self.cli("show", "tree", "@F@", "--relatives")["linked"], [])
        with closing(sqlite3.connect(self.db)) as db, db:
            db.execute("UPDATE evidence SET url=NULL,body=? WHERE locator='@F@'",
                       ("0 @F@ FAM\n1 CHIL @I1@",))
        self.assertIn("Reimport", self.cli("show", "tree", "@F@", "--relatives", ok=False).decode())
        self.assertIn("CHIL", self.cli("show", "tree", "@F@", "--fol")["record"])
        self.cli("show", "tree", "@F@", "--rel", ok=False)
        raw = b"0 HEAD\n0 @I@ INDI\n1 FAMC @C@\n1 FAMS @S@\n0 @C@ FAM\n1 CHIL @I@\n0 @S@ FAM\n1 HUSB @I@\n0 TRLR"
        self.load("gedcom", raw)
        self.assertEqual([r["tag"] for r in self.cli("show", "tree", "@I@", "--relatives")["linked"]],
                         ["FAMC", "FAMS"])

    def test_relatives_reject_continuations_and_preserve_legacy_modes(self):
        raw = "0 HEAD\n0 @I@ INDI\n1 FAMC @F\u200b1@\n0 @F1@ FAM\n1 CHIL @I@\n0 TRLR"
        self.load("gedcom", raw.encode())
        self.assertIn("1 FAMC @F1@", self.cli("show", "tree", "@I@")["record"])
        self.assertEqual(self.cli("show", "tree", "@I@", "--follow")["linked"][0]["locator"], "@F1@")
        self.assertEqual(self.cli("show", "tree", "@I@", "--relatives")["linked"], [])
        hit, = self.cli("search", "--local", "FAMC")["hits"]
        self.assertEqual(hit["title"], "@I@ INDI")
        self.assertIsNone(hit["url"])
        for tag in ("CONT", "CONC", "PEDI"):
            raw = f"0 HEAD\n0 @F@ FAM\n1 CHIL @I@\n2 {tag} suffix\n0 @I@ INDI\n1 NAME Name\n0 TRLR"
            self.load("gedcom", raw.encode())
            self.assertEqual(len(self.cli("show", "tree", "@F@", "--relatives")["linked"]),
                             int(tag == "PEDI"))

    def test_relatives_exact_budget(self):
        root = "0 HEAD\n0 @F@ FAM\n"
        self.load("gedcom", (root + "".join(f"1 CHIL @I{i}@\n" for i in range(8)) + "0 TRLR").encode())
        reply = self.cli("show", "tree", "@F@", "--relatives")
        self.assertEqual(len(reply["linked"]), 8)
        self.assertFalse(reply["more"])
        template = root + "1 CHIL @I@\n1 NOTE {}\n0 @I@ INDI\n1 NAME " + "a"*8000 + "\n0 TRLR"
        self.load("gedcom", template.format("x").encode())
        reply = self.cli("show", "tree", "@F@", "--relatives")
        size = len(json.dumps(reply, ensure_ascii=False, separators=(",", ":")).encode()) + 1
        for extra in (0, 1):
            self.load("gedcom", template.format("x" * (16385 - size + extra)).encode())
            reply = self.cli("show", "tree", "@F@", "--relatives")
            self.assertEqual(reply["more"], bool(extra))
            self.assertEqual(len(reply["linked"]), 1 - extra)

    def test_relatives_enforce_limits(self):
        root = "0 HEAD\n0 @F@ FAM\n"
        self.load("gedcom", (root + "".join(f"1 CHIL @I{i}@\n" for i in range(9)) + "0 TRLR").encode())
        many = self.cli("show", "tree", "@F@", "--relatives")
        self.assertEqual(len(many["linked"]), 8)
        self.assertTrue(many["more"])
        big = root + "1 CHIL @I@\n1 NOTE " + "林"*3000 + "\n0 @I@ INDI\n1 NAME " + "a"*8000 + "\n0 TRLR"
        self.load("gedcom", big.encode())
        clipped = self.cli("show", "tree", "@F@", "--relatives")
        self.assertTrue(clipped["more"])
        self.assertEqual(clipped["linked"], [])
        with closing(sqlite3.connect(self.db)) as db, db:
            db.execute("UPDATE evidence SET body=? WHERE locator='@F@'", ("x" * 16384,))
        self.cli("show", "tree", "@F@", "--relatives", ok=False)

    def test_follow_citations_once_and_only_in_this_tree(self):
        tree = b"""0 HEAD
0 @I1@ INDI
1 FAMC @F1@
1 FAMS @F1@
1 NOTE @N1@
1 NOTE see @N2@
1 FILE @N2@
0 @F1@ FAM
1 CHIL @I1@
1 NOTE @N1@
1 SOUR @S1@
2 PAGE Folio 42
0 @S1@ SOUR
1 TITL Register
1 NOTE @N1@
0 @N1@ NOTE Original
1 SOUR @missing@
0 @N2@ NOTE Separate
0 TRLR"""
        self.load("gedcom", tree)
        self.load("gedcom", tree.replace(b"@missing@", b"@S1@").replace(b"Register", b"Wrong"), "other")
        self.assertNotIn("linked", self.cli("show", "tree", "@I1@"))
        result = self.cli("show", "tree", "@I1@", "--follow")
        self.assertFalse(result["more"])
        links = result["linked"]
        self.assertEqual([r["locator"] for r in links], ["@F1@", "@N1@", "@S1@", "@missing@"])
        self.assertIn("Folio 42", links[0]["record"])
        self.assertEqual(links[1]["from"], "@I1@")
        self.assertEqual((links[2]["from"], links[2]["tag"]), ("@F1@", "SOUR"))
        self.assertIn("TITL Register", links[2]["record"])
        self.assertIsNone(links[3]["record"])
        self.assertEqual(self.cli("show", "tree", "@absent@", "--follow")["linked"], [])
        self.db = self.db.with_name("public.db")
        self.cli("add", "tree", doc=clip)
        self.cli("show", "tree", "@I1@", "--follow", ok=False)

    def test_pointer_type_and_first_reference(self):
        for tags in ["NOTE SNOTE", "SNOTE NOTE"]:
            first, second = tags.split()
            for target in [first, second]:
                tree = f"0 HEAD\n0 @I@ INDI\n1 {first} @N@\n1 {second} @N@\n0 @N@ {target} one\n0 TRLR"
                self.load("gedcom", tree.encode())
                ref, = self.cli("show", "tree", "@I@", "--follow")["linked"]
                self.assertEqual(ref["tag"], first)
                self.assertEqual(ref["record"] is not None, first == target)

    def test_follow_caps_and_depth(self):
        def follow(parts):
            self.load("gedcom", ("0 HEAD\n0 @I@ INDI\n" + parts + "0 TRLR").encode())
            return self.cli("show", "tree", "@I@", "--follow")
        result = follow("".join(f"1 SOUR @S{n}@\n" for n in range(9)))
        self.assertTrue(result["more"])
        self.assertEqual(len(result["linked"]), 8)
        deep = "1 FAMS @F@\n0 @F@ FAM\n1 SOUR @S@\n0 @S@ SOUR\n1 NOTE @N@\n"
        self.assertTrue(follow(deep)["more"])
        large = follow("1 NAME " + "海" * 3500 + "\n1 NOTE @N@\n0 @N@ NOTE " + "é" * 5000 + "\n")
        self.assertIn("海" * 3500, large["record"])
        self.assertEqual(large["linked"], [])
        self.assertTrue(large["more"])

    def test_follow_limits_encoded_bytes_including_newline(self):
        import runpy
        lib = runpy.run_path(str(tool))
        root = "0 @I@ INDI\n1 NOTE @N@\n1 NAME " + "林" * 2500
        def load_size(n):
            self.load("gedcom", (f"0 HEAD\n{root}\n0 @N@ NOTE " + "x" * n + "\n0 TRLR").encode())
            return self.cli("show", "tree", "@I@", "--follow")
        n = 1 + 16384 - len(lib["encode"](load_size(1)))
        full = load_size(n)
        self.assertEqual(len(lib["encode"](full)), 16384)
        self.assertFalse(full["more"])
        overflow = load_size(n + 1)
        self.assertTrue(overflow["more"])
        self.assertEqual(overflow["linked"], [])
        self.assertEqual(overflow["record"], root)
        with closing(sqlite3.connect(self.db)) as db, db:
            db.execute("UPDATE evidence SET body=? WHERE locator='@I@'", ("x" * 16384,))
        self.cli("show", "tree", "@I@", "--follow", ok=False)

    def test_indexed_lookup_keeps_exact_case_and_punctuation(self):
        import runpy
        lookup = runpy.run_path(str(tool))["record_by_id"]
        ids = ["a-b", "a.b", "A-B", "a_b", "---", "a-bc", ".x1", "0"]
        tree = "0 HEAD\n" + "".join(f"0 @I{i}@ INDI\n1 NAME Test\n" for i in range(5000))
        tree += "".join(f"0 @{key}@ NOTE value{n}\n" for n, key in enumerate(ids)) + "0 TRLR"
        self.load("gedcom", tree.encode())
        with closing(sqlite3.connect(self.db)) as db, db:
            for n, key in enumerate(ids):
                self.assertIn(f"value{n}", lookup(db, "tree", f"@{key}@"))
            db.set_progress_handler(lambda: 1, 5000)
            self.assertIn("@I4999@", lookup(db, "tree", "@I4999@"))

    def test_follow_keeps_one_snapshot(self):
        import runpy
        from unittest.mock import patch
        self.load("gedcom", b"0 HEAD\n0 @I@ INDI\n1 SOUR @S@\n0 @S@ SOUR\n1 TITL Old\n0 TRLR")
        with closing(sqlite3.connect(self.db)) as writer, writer:
            writer.execute("PRAGMA journal_mode=WAL")
            show = runpy.run_path(str(tool))["show"]
            original = show.__globals__["record_by_id"]
            def swap(db, batch, key):
                record = original(db, batch, key)
                if key == "@I@":
                    writer.execute("UPDATE evidence SET body='0 @S@ SOUR' WHERE locator='@S@'")
                    writer.commit()
                return record
            with patch.dict(show.__globals__, record_by_id=swap):
                result = show(self.db, "tree", "@I@", True)
            self.assertIn("Old", result["linked"][0]["record"])
            self.assertNotIn("Old", show(self.db, "tree", "@S@")["record"])

    def test_many_matches_singles_and_applies_limits_after_ranking(self):
        self.load("notes", b"Lyon register\nLyon parish\nLyon parish\nLyon parish\nLyon Lyon Lyon\n")
        self.load("csv", b"City\nLyon\n", "other")
        queries = ["Lyon", "missing", "Lyon parish", "Lyon"]
        flags = ["--local", "--phrase", "--source", "notes", "--batch", "tree", "--limit", "2"]
        rows = self.cli("search-many", *flags, doc=queries)
        self.assertEqual(rows, [self.cli("search", *flags, q) for q in queries])
        self.assertEqual(rows[0]["hits"][0]["locator"], "line 5")
        self.assertTrue(rows[0]["more"])
        self.assertFalse(rows[1]["more"])
        self.assertTrue(rows[2]["more"])
        ties = self.cli("search-many", "--local", "--limit", "3", doc=["Lyon parish"])[0]
        self.assertEqual([h["locator"] for h in ties["hits"]], ["line 2", "line 3", "line 4"])
        self.assertFalse(ties["more"])
        self.assertEqual(len(self.cli("search-many", "--local", doc=["Lyon"] * 32)), 32)
        self.cli("search-many", doc=queries, ok=False)

    def test_many_skips_repeated_public_citations_before_limiting(self):
        for i in range(6):
            self.cli("add", f"same{i}", doc=clip)
        for i in range(2):
            self.cli("add", f"other{i}", doc=dict(clip, url=f"https://www.youtube.com/watch?v=zbc0123_-Y{i}"))
        result, = self.cli("search-many", "--limit", "2", "--source", "youtube", doc=["piano"])
        self.assertEqual(result, self.cli("search", "--limit", "2", "piano"))
        self.assertEqual(len({h["url"] for h in result["hits"]}), 2)
        self.assertTrue(result["more"])
        self.cli("search-many", "--local", doc=["piano"], ok=False)

    def test_only_visible_public_hits_need_excerpts(self):
        import runpy
        from types import SimpleNamespace

        cue = clip["cues"][0]
        # The second cue has the same URL, including the rounded start second.
        self.cli("add", "sample", doc=dict(clip, cues=[cue] * 200 + [
            dict(cue, start_ms=2800), dict(cue, start_ms=3900, end_ms=4100)]))
        self.cli("add", "post", doc=thread)
        args = SimpleNamespace(local=False, source="youtube", batch=None, limit=2)
        lookup = runpy.run_path(str(tool))["lookup"]
        marks = []
        with closing(sqlite3.connect(self.db)) as db:
            db.execute("BEGIN")
            # Count highlight delimiters without relying on a time threshold.
            db.create_function("char", 1, lambda n: marks.append(n) or chr(n))
            result = lookup(db, args, '"piano hammer"')
        self.assertEqual([h["locator"] for h in result["hits"]], ["2345-3250 ms", "2800-3250 ms"])
        self.assertTrue(result["more"])
        self.assertEqual(marks.count(1), 2)
        self.assertEqual(marks.count(2), 2)
        query = ["--source", "youtube", "--phrase", "--limit", "2"]
        self.assertEqual(result, self.cli("search", *query, "piano hammer"))
        self.assertEqual([result], self.cli("search-many", *query, doc=["piano hammer"]))
        full = self.cli("search", "piano hammer", "--source", "youtube", "--limit", "3")
        self.assertEqual(len(full["hits"]), 3)
        self.assertFalse(full["more"])

    def test_saved_search_exact_byte_limit(self):
        import runpy
        from types import SimpleNamespace
        from unittest.mock import patch

        self.cli("add", "saved", doc={"hits": [
            dict(url=f"https://example.org/{i}", title="Piano", snippet="Été") for i in range(4)]})
        module = runpy.run_path(str(tool))
        lookup, encode = module["lookup"], module["encode"]
        args = SimpleNamespace(local=False, source="web", batch=None, limit=4)
        with closing(sqlite3.connect(self.db)) as db:
            db.execute("BEGIN")
            def read():
                return lookup(db, args, '"Piano"')
            full = read()
            size = len(encode(full))
            with patch.dict(lookup.__globals__, MAX_OUTPUT=size):
                self.assertEqual(read(), full)
            with patch.dict(lookup.__globals__, MAX_OUTPUT=size - 1):
                self.assertEqual(read(), dict(full, hits=full["hits"][:-1], more=True))

    def test_many_rejects_bad_input_without_emitting_earlier_hits(self):
        self.load("notes", b"record secretvalue")
        for bad in [
            b"", b'["record", "\xff"]', b'["record"]' + b" " * 65536,
            "record", [], ["record"] * 33, ["record", None], ["record", True],
            ["record", ""], ["record", "x" * 481], ["record", "word " * 25],
            ["record", "\ud800secretvalue"],
        ]:
            self.cli("search-many", "--local", doc=bad, ok=False)
        error = self.cli("search-many", "--local", doc=["record", "?!"], ok=False)
        self.assertIn(b"query 2", error)
        self.cli("search-many", "secretvalue", "--local", doc=["record"], ok=False)
        self.cli("search-many", "--local", "--limit", "21", doc=["record"], ok=False)

    def test_many_reads_one_snapshot_with_a_bounded_local_sort(self):
        import io
        import runpy
        from unittest.mock import patch

        self.load("notes", b"melrose\n" * 500)
        main = runpy.run_path(str(tool))["main"]
        lookup = main.__globals__["lookup"]
        with closing(sqlite3.connect(self.db)) as writer, writer:
            writer.execute("PRAGMA journal_mode=WAL")
            statements = []
            def swap(db, args, text):
                db.set_trace_callback(statements.append)
                row = lookup(db, args, text)
                if text == '"first"':
                    writer.execute("DELETE FROM evidence")
                    writer.commit()
                return row

            def exercise(function):
                with patch.dict(main.__globals__, lookup=function), \
                     patch.object(sys, "argv", [str(tool), "--db", str(self.db), "search-many", "--local"]), \
                     patch.object(sys, "stdin", io.TextIOWrapper(io.BytesIO(b'["first","melrose"]'))), \
                     patch.object(sys, "stdout", io.TextIOWrapper(io.BytesIO())) as output:
                    try:
                        main()
                    except SystemExit as error:
                        self.assertEqual(output.buffer.getvalue(), b"")
                        self.assertTrue(str(error).startswith("Check the LSS response"))
                        raise
                    return list(map(json.loads, output.buffer.getvalue().splitlines()))

            for failure in [sqlite3.OperationalError("secretvalue"), "x" * 16384]:
                def fail_second(db, args, text):
                    if text == '"first"':
                        return lookup(db, args, text)
                    if isinstance(failure, Exception):
                        raise failure
                    return failure
                with self.assertRaises(SystemExit):
                    exercise(fail_second)
            first, second = exercise(swap)
            self.assertEqual(first["hits"], [])
            self.assertEqual(len(second["hits"]), 4)
            self.assertTrue(second["more"])
            selects = [q for q in statements if "ORDER BY bm25" in q]
            self.assertEqual(len(selects), 2)
            self.assertTrue(all("LIMIT 5" in q for q in selects))
        self.assertFalse(self.cli("search", "--local", "melrose")["hits"])

    def test_index_order_pages_do_not_skip_matches(self):
        self.load("notes", "Éva Oak\nother\nOak Eva\nÉva Oak\nEva Oak\n".encode())
        self.load("csv", b"name,street\nEva,Oak\n", "register")
        self.load("gedcom", b"0 HEAD\n0 @I1@ INDI\n1 NAME Eva Oak\n0 TRLR", "family")
        flags = ["--local", "--order", "index", "--limit", "2"]
        query = "Eva Oak"
        first = self.cli("search", query, *flags)
        self.assertEqual((first["order"], first["next_after"], first["more"]), ("index", 3, True))
        mid = self.cli("search", query, *flags, "--after", str(first["next_after"]))
        last = self.cli("search", query, *flags, "--after", str(mid["next_after"]))
        self.assertFalse(last["more"])
        self.assertNotIn("next_after", last)
        self.assertEqual([(h["batch"], h["locator"]) for h in first["hits"] + mid["hits"] + last["hits"]],
                         [("tree", f"line {i}") for i in (1, 3, 4, 5)] + [("register", "line 2"), ("family", "@I1@")])
        rows = self.cli("search-many", *flags, doc=[query, "missing", query])
        self.assertEqual(rows, [first, self.cli("search", query, *flags, "--after", str(2**63 - 1)), first])
        csv = self.cli("search", query, *flags, "--batch", "register", "--source", "csv")
        self.assertEqual(csv["hits"], last["hits"][:1])
        self.assertFalse(csv["more"])
        phrase = self.cli("search", query, *flags, "--phrase", "--after", "1")
        self.assertEqual([h["locator"] for h in phrase["hits"]], ["line 4", "line 5"])
        self.assertEqual(phrase["hits"][0]["excerpt"], "[Éva Oak]")
        near = self.cli("search", query, *flags, "--near", "0", "--after", "1")
        self.assertEqual([h["locator"] for h in near["hits"]], ["line 3", "line 4"])
        self.assertIn("[Oak]", near["hits"][0]["excerpt"])
        ranked = self.cli("search", query, "--local")
        self.assertEqual(self.cli("search", query, "--local", "--order", "ranked"), ranked)
        self.assertNotIn("order", ranked)

    def test_index_order_recovers_at_byte_cap(self):
        text = "needle " + "雪" * 4092
        self.load("notes", ((text + "\n") * 24).encode(), "x" * 48)
        request = dict(query="needle", order="index", limit=20)
        locators = []
        while True:
            page = self.cli("search-stream", doc=json.dumps(request).encode() + b"\n")
            self.assertGreater(len(page["hits"]), 0)
            self.assertLess(len(page["hits"]), 20)
            locators.extend(h["locator"] for h in page["hits"])
            self.assertLessEqual(len(locators), 24)
            if not page["more"]:
                self.assertNotIn("next_after", page)
                break
            self.assertEqual(page["next_after"], len(locators))
            request["after"] = page["next_after"]
        self.assertEqual(locators, [f"line {n}" for n in range(1, 25)])

    def test_index_order_rejects_bad_cursors_and_public_reads(self):
        self.cli("add", "a", doc=clip)
        self.cli("search", "piano", "--order", "index", ok=False)
        self.cli("search-many", "--order", "index", doc=["piano"], ok=False)
        self.db = self.db.with_name("private.db")
        self.load("notes", b"piano\npiano")
        self.cli("search-many", "--local", "--order", "index", "--after", "1", doc=["piano"], ok=False)
        self.cli("search", "piano", "--local", "--after", "1", ok=False)
        for value in ("0", "-1", str(2**63), "secretvalue"):
            self.cli("search", "piano", "--local", "--order", "index", "--after", value, ok=False)
        bad = [dict(order=o) for o in ["secretvalue", None, []]] + [dict(after=1)]
        bad.extend(dict(order="index", after=v) for v in [None, 0, -1, 2**63, "1", 1.5, True])
        inputs = [*bad, dict(order="index", after=1)]
        data = "".join(json.dumps(dict(query="piano", **options))+"\n" for options in inputs).encode()
        p = subprocess.run([sys.executable, "-I", tool, "--db", self.db, "search-stream"],
                           input=data, capture_output=True, timeout=5, check=True)
        self.assertEqual(p.stderr, b"")
        replies = list(map(json.loads, p.stdout.splitlines()))
        self.assertEqual(replies[:-1], [{"error":"invalid_request"}] * len(bad))
        self.assertEqual(replies[-1]["hits"][0]["locator"], "line 2")

    def test_index_order_seek_skips_earlier_hits(self):
        import runpy
        from types import SimpleNamespace
        self.load("notes", b"ledger\n" * 10000)
        lookup = runpy.run_path(str(tool))["lookup"]
        args = SimpleNamespace(local=True, batch=None, source=None, limit=4, after=0)
        with closing(sqlite3.connect(self.db)) as db:
            ticks = []
            db.set_progress_handler(lambda: ticks.append(1), 100)
            for after in (0, 4000, 9900):
                ticks.clear()
                args.after = after
                page = lookup(db, args, '"ledger"')
                self.assertEqual(page["next_after"], after + 4)
                self.assertLess(len(ticks), 50)
            ticks.clear()
            db.execute("SELECT rowid FROM evidence WHERE evidence MATCH 'ledger' ORDER BY rowid LIMIT 5 OFFSET 9900").fetchall()
            self.assertGreater(len(ticks), 100)

    def test_near_respects_gap_order_field_and_filters(self):
        self.load("notes", "Éva Oak\nOak Éva\nOak near Éva\nÉva one two Oak".encode(), "village")

        def lines(*flags):
            found = self.cli("search", "--local", "Eva Oak", *flags)
            return {h["locator"] for h in found["hits"]}
        self.assertEqual(lines("--phrase"), {"line 1"})
        self.assertEqual(lines("--near", "0"), {"line 1", "line 2"})
        self.assertEqual(lines("--near", "1"), {"line 1", "line 2", "line 3"})
        self.assertEqual(lines("--near", "2"), {f"line {n}" for n in range(1, 5)})
        result = self.cli("search-many", "--local", "--near", "1", doc=["Eva Oak"])
        self.assertEqual(result, [self.cli("search", "--local", "Eva Oak", "--near", "1")])
        self.cli("search", "--local", "Eva", "--near", "0", ok=False)
        for options in [["--near", "0", "--phrase"], ["--near", "51"], ["--near", "-1"]]:
            self.cli("search-many", "--local", *options, doc=["Eva Oak"], ok=False)

    def test_near_never_crosses_title_and_body(self):
        self.cli("add", "sample", doc={"hits": [
            dict(url="https://example.org/register", title="Eva", snippet="Oak")]})
        self.assertEqual(len(self.cli("search", "Eva Oak")["hits"]), 1)
        self.assertFalse(self.cli("search", "Eva Oak", "--near", "50")["hits"])

    def test_stream_refs(self):
        self.load("notes", "été 🚲 Oak Oak".encode(), "memo")
        self.load("csv", b"entry\nOak\n", "table")
        self.load("gedcom", b"0 HEAD\n0 @I9666@ INDI\n1 NAME Oak\n0 TRLR", "tree")
        self.load("pages", b"Oak", "book")
        self.load("trials", self.study(), "trial")

        def send(*requests):
            raw = b"".join(json.dumps(q).encode() + b"\n" for q in requests)
            proc = subprocess.run([sys.executable, "-I", tool, "--db", self.db, "search-stream"],
                                  input=raw, capture_output=True, check=True, timeout=10)
            lines = proc.stdout.splitlines(keepends=True)
            self.assertEqual(len(lines), len(requests))
            self.assertTrue(all(len(line) <= 16384 for line in lines))
            return list(map(json.loads, lines))

        for source in ("notes", "csv", "gedcom", "pages", "trials"):
            quote = "Étoile" if source == "trials" else "Oak"
            q = dict(query=quote, source=source)
            plain, extra = send(q, dict(q, refs=True))
            refs = [hit.pop("evidence_ref") for hit in extra["hits"]]
            self.assertEqual(plain, extra)
            check = dict(evidence_ref=refs[0], quote=quote)
            match, absent = send(check, dict(check, quote=quote.lower()))
            self.assertEqual(match["status"], "matched")
            self.assertEqual(match["source"], source)
            self.assertEqual(set(match), set(absent) | {"start_byte", "end_byte"})
            self.assertEqual(match["evidence_ref"], refs[0])
            with closing(sqlite3.connect(self.db)) as db:
                stored = db.execute("SELECT batch,locator FROM evidence WHERE rowid=?",
                                    (int(refs[0].split(".")[1]),)).fetchone()
            for reply in (match, absent):
                self.assertEqual((reply["batch"], reply["locator"]), stored)
            self.assertEqual(match["end_byte"] - match["start_byte"], len(quote.encode()))
            self.assertEqual(absent["status"], "absent")
            self.assertEqual(set(absent), {"status", "source", "batch", "locator", "evidence_ref", "safety_notice"})
            if source == "notes":
                self.assertEqual(match["start_byte"], len("été 🚲 ".encode()))
                memo = check
        for bad in send(*[dict(check, quote=v) for v in (" ", 3, "\ud800", "x"*481)],
                        dict(check, query="Oak"), dict(q, refs=1), dict(q, refs=None),
                        dict(check, evidence_ref="v1.9223372036854775808." + "f"*64)):
            self.assertEqual(bad, {"error": "invalid_request"})
        stale = dict(status="stale", safety_notice=match["safety_notice"])
        with closing(sqlite3.connect(self.db)) as db:
            db.execute("UPDATE evidence SET source='csv' WHERE batch='memo'")
            db.commit()
            self.assertEqual(send(memo), [stale])
            db.execute("UPDATE evidence SET source='notes' WHERE batch='memo'")
            db.commit()
            self.assertEqual(send(memo)[0]["status"], "matched")
            for field in ("source", "url", "title", "body", "locator", "batch"):
                original = db.execute(f"SELECT {field} FROM evidence WHERE batch='memo'").fetchone()[0]
                db.execute(f"UPDATE evidence SET {field}=coalesce({field},'')||'x' WHERE batch='memo'")
                db.commit()
                self.assertEqual(send(memo), [stale])
                db.execute(f"UPDATE evidence SET {field}=? WHERE batch LIKE 'memo%'", (original,))
                db.commit()
                self.assertEqual(send(memo)[0]["status"], "matched")
            db.execute("DELETE FROM evidence WHERE batch='memo'")
            db.commit()
        self.assertEqual(send(memo), [stale])
        self.load("notes", ("Oak " + "葉"*530 + "\n").encode()*25, "long")
        q = dict(query="Oak", batch="long", refs=True, order="index", limit=20)
        seen = []
        while len(seen) < 25:
            result, = send(q)
            self.assertTrue(result["hits"])
            seen.extend(h["locator"] for h in result["hits"])
            if not result["more"]:
                break
            q["after"] = result["next_after"]
        self.assertEqual(seen, [f"line {n}" for n in range(1, 26)])

    def test_stream_observes_refresh_and_rechecks_index(self):
        self.load("notes", b"Oak near Eva", "village")
        self.load("csv", b"entry\n\"Oak near\nEva\"\n", "register")
        self.load("gedcom", "0 HEAD\n0 @I9666@ INDI\n1 NAME Léonore Miraflores\n0 TRLR".encode())
        code = """import runpy,sys,signal
if hasattr(signal, "alarm"): signal.alarm(15)
def audit(event, args):
    if event.startswith('socket.'): raise AssertionError(event)
sys.addaudithook(audit)
sys.argv=sys.argv[1:]
runpy.run_path(sys.argv[0], run_name='__main__')"""
        with subprocess.Popen([sys.executable, "-I", "-c", code, tool, "--db", self.db, "search-stream"],
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
            def ask(data):
                proc.stdin.write((data if isinstance(data, bytes) else json.dumps(data).encode()) + b"\n")
                proc.stdin.flush()
                line = proc.stdout.readline()
                self.assertTrue(line.endswith(b"\n") and len(line) <= 16384)
                return json.loads(line)
            try:
                self.load("pages", b"lunar\nsurface", "book")
                ref = ask({"query": "lunar surface", "source": "pages"})["hits"][0]["page_ref"]
                for bad in [{"page_ref": None}, {"page_ref": "secretvalue"}, {"page_ref": ref, "query": "lunar"}]:
                    self.assertEqual(ask(bad), {"error": "invalid_request"})
                self.assertEqual(ask({"page_ref": ref}), self.cli("show-page", ref))
                self.load("pages", b"updated", "book")
                self.assertIsNone(ask({"page_ref": ref})["record"])
                query = dict(query="Eva Oak", near=1, batch="village", source="notes", limit=1)
                self.assertEqual(ask(query)["hits"][0]["locator"], "line 1")
                self.assertFalse(ask(dict(query, near=0))["hits"])
                for raw in (b'{"query":"secretvalue","phrase":1}', b'{"query":"secretvalue","near":1}'):
                    self.assertEqual(ask(raw), {"error":"invalid_request"})
                self.assertEqual(ask(dict(query="Oak Eva", source="csv", near=1))["hits"][0]["locator"], "lines 2-3")
                self.assertEqual(ask(dict(query="Léonore Miraflores", phrase=True))["hits"][0]["locator"], "@I9666@")
                with closing(sqlite3.connect(self.db, timeout=0)) as writer:
                    writer.execute("BEGIN EXCLUSIVE")
                    writer.rollback()
                receipt = ask(dict(query, refs=True))["hits"][0]["evidence_ref"]
                check = dict(evidence_ref=receipt, quote="Oak")
                self.abort_on_fail()
                self.load("notes", b"inserted\nfail", "village", ok=False)
                self.assertEqual(len(ask(query)["hits"]), 1)
                self.assertFalse(ask({"query":"inserted"})["hits"])
                self.assertEqual(ask(check)["status"], "matched")
                self.load("notes", b"Pine", "village")
                self.assertEqual(ask(check)["status"], "stale")
                self.assertEqual(ask(query)["hits"], [])
                self.assertEqual(ask({"query":"Pine"}), self.cli("search", "--local", "Pine"))
                if os.name == "posix":
                    self.db.chmod(0o644)
                    self.assertEqual(ask(check), {"error":"index_unavailable"})
                    self.assertEqual(ask({"query":"Pine"}), {"error":"index_unavailable"})
                    self.assertEqual(ask({"page_ref": ref}), {"error":"index_unavailable"})
                    self.db.chmod(0o600)
                self.assertTrue(ask({"query":"Pine"})["hits"])
                self.db.rename(self.db.with_name("saved.db"))
                self.cli("add", "sample", doc=clip)
                self.assertEqual(ask({"query":"piano"}), {"error":"index_unavailable"})
                self.assertEqual(ask({"page_ref": ref}), {"error":"index_unavailable"})
            finally:
                proc.stdin.close()
                status = proc.wait(timeout=5)
            self.assertEqual((status, proc.stdout.read(), proc.stderr.read()), (0, b"", b""))

    def test_stream_requires_pipe(self):
        self.load("notes", b"Oak")
        cmd = [sys.executable, "-I", tool, "--db", self.db, "search-stream"]
        with tempfile.TemporaryFile() as data:
            data.write(b'{"query":"Oak"}\n')
            data.seek(0)
            result = subprocess.run(cmd, stdin=data, capture_output=True, timeout=5)
        self.assertEqual((result.returncode, result.stdout), (1, b""))
        self.assertTrue(result.stderr.startswith(b"Check the LSS response"))

    @unittest.skipUnless(os.name == "posix", "rename an open working directory")
    def test_stream_pins_relative_path_at_startup(self):
        original = self.db.parent / "records"
        moved = self.db.parent / "moved"
        original.mkdir()
        self.db = original / self.db.name
        self.load("notes", b"Oak")
        cmd = [sys.executable, "-I", tool.absolute(), "--db", self.db.name, "search-stream"]
        with subprocess.Popen(cmd, cwd=original, stdin=-1, stdout=-1, stderr=-1) as proc:
            def probe():
                proc.stdin.write(b'{"query":"Oak"}\n')
                proc.stdin.flush()
                return json.loads(proc.stdout.readline())
            self.assertTrue(probe()["hits"])
            original.rename(moved)
            self.assertEqual(probe(), {"error":"index_unavailable"})
            moved.rename(original)
            self.assertTrue(probe()["hits"])
            self.assertEqual(proc.communicate(timeout=5), (b"", b""))
            self.assertEqual(proc.returncode, 0)

    def test_stream_rejects_full_line_without_waiting_for_eof(self):
        cmd = [sys.executable, "-I", tool, "--db", self.db, "search-stream"]
        with subprocess.Popen(cmd, stdin=-1, stdout=-1, stderr=-1) as proc:
            proc.stdin.write(b'{"query":"secretvalue"}'.ljust(4096))
            proc.stdin.flush()
            try:
                self.assertEqual(proc.wait(timeout=5), 1)
            finally:
                if proc.poll() is None:
                    proc.kill()
            self.assertEqual(proc.stdout.read(), b"")
            self.assertNotIn(b"secretvalue", proc.stderr.read())

    def test_stream_invalid_input_and_frame_boundaries(self):
        self.load("notes", b"Oak Street")
        cmd = [sys.executable, "-I", tool, "--db", self.db, "search-stream"]
        bad = [b'\xff', b'{"query":"first","query":"secretvalue"}', b'{"query":NaN}', b'',
               b'['*1500 + b']'*1500, b'{"query":"\\ud800"}', b"null", b"{}"]
        for opt in [dict(batch=False), dict(batch=""), dict(query=[]), dict(query=""), dict(limit=True),
                    dict(phrase=1), dict(near=True), dict(near=0, phrase=True), dict(source="web"),
                    dict(source=None), dict(near=None), dict(batch="../secretvalue"), dict(db="secretvalue")]:
            bad.append(json.dumps({"query":"Oak Street", **opt}).encode())
        final = b'{"query":"Oak"}'.ljust(4095) + b'\n'
        def run(data):
            return subprocess.run(cmd, input=data, capture_output=True, timeout=5)
        response = run(b"\n".join(bad) + b"\n" + final)
        self.assertEqual((response.returncode, response.stderr), (0, b""))
        replies = list(map(json.loads, response.stdout.splitlines()))
        self.assertEqual(replies[:-1], [{"error":"invalid_request"}] * len(bad))
        self.assertEqual(len(replies[-1]["hits"]), 1)
        for bad_frame in (final[:-1], b' ' + final + final, b'x'*5000 + final):
            r = run(bad_frame)
            self.assertEqual((r.returncode, r.stdout), (1, b""))
            self.assertTrue(r.stderr.startswith(b"Check the LSS response"))

    def test_many_runs_identical_expressions_once(self):
        import io
        import runpy
        from unittest.mock import Mock, patch
        self.load("notes", b"oak tree")
        main = runpy.run_path(str(tool))["main"]
        spy = Mock(wraps=main.__globals__["lookup"])
        with (
            patch.object(sys, "argv", [str(tool), "--db", str(self.db), "search-many", "--local"]),
            patch.object(sys, "stdin", io.TextIOWrapper(io.BytesIO(b'["oak","pine","oak!","pine"]'))),
            patch.object(sys, "stdout", io.TextIOWrapper(io.BytesIO())) as output,
            patch.dict(main.__globals__, lookup=spy),
        ):
            main()
            lines = output.buffer.getvalue().splitlines()
        self.assertEqual(spy.call_count, 2)
        self.assertEqual(len(lines), 4)
        self.assertEqual(lines[:2], lines[2:])

    def test_ranked_local_metadata_reads(self):
        import runpy
        from types import SimpleNamespace
        from unittest.mock import patch

        self.load("notes", b"atlas common\n" * 500)
        module = runpy.run_path(str(tool))
        lookup = module["lookup"]
        args = SimpleNamespace(local=True, source=None, batch=None, limit=3, after=None, refs=True)
        with closing(sqlite3.connect(self.db)) as db:
            db.executemany("INSERT INTO evidence VALUES('gedcom',?,'','atlas common',?,'tree')",
                           [(f"hidden{9-i}", f"@I{i}@") for i in range(6)])
            db.execute("INSERT INTO evidence VALUES('csv',NULL,'atlas','atlas','row 2','other')")
            db.commit()
            trace = []
            db.set_trace_callback(trace.append)

            def run():
                trace.clear()
                result = lookup(db, args, '"atlas"')
                reads = sum(s.startswith("--") and "evidence_content" in s for s in trace)
                return result, reads

            fast, count = run()
            self.assertTrue(any("JOIN main.evidence_content" in sql for sql in trace))
            self.assertEqual([r["locator"] for r in fast["hits"]], ["row 2", "@I0@", "@I1@"])
            self.assertTrue(fast["more"])
            self.assertLess(count, 20)
            with patch.dict(lookup.__globals__, standard_content=lambda _: False):
                original, baseline = run()
            self.assertEqual(original, fast)
            if baseline:  # Some SQLite builds omit virtual table statements from tracing.
                self.assertGreaterEqual(baseline, 500)
            db.execute("DELETE FROM evidence")
            db.executemany("INSERT INTO evidence VALUES('notes',?,'','atlas',?,?)", [
                ("z", "first", "a"), ("a", "line", "b"), ("a", "line", "a"),
                ("b", "first", "z"), ("a", "other", "a"),
            ])
            ties, _ = run()
            self.assertEqual([(h["url"], h["locator"], h["batch"]) for h in ties["hits"]],
                             [("a", "line", "a"), ("a", "line", "b"), ("a", "other", "a")])
            with patch.dict(lookup.__globals__, standard_content=lambda _: False):
                self.assertEqual(run()[0], ties)
            db.rollback()
            for args.source, args.batch in [("notes", None), (None, "tree"), ("csv", "other")]:
                filtered, _ = run()
                with patch.dict(lookup.__globals__, standard_content=lambda _: False):
                    self.assertEqual(run()[0], filtered)

    def test_ranked_local_external_content_and_failed_probe(self):
        import runpy
        from types import SimpleNamespace

        module = runpy.run_path(str(tool))
        args = SimpleNamespace(local=True, source=None, batch=None, limit=3, after=None)
        with closing(sqlite3.connect(":memory:")) as db:
            db.execute("CREATE VIRTUAL TABLE " + module["EVIDENCE_FTS"])
            self.assertTrue(module["standard_content"](db))
            db.execute("ALTER TABLE evidence_content ADD COLUMN unexpected")
            self.assertFalse(module["standard_content"](db))
        with closing(sqlite3.connect(":memory:")) as db:
            db.executescript("""
                CREATE TABLE records(source,url,title,body,locator,batch);
                INSERT INTO records VALUES('notes',NULL,'','atlas','line 1','town');
                CREATE VIRTUAL TABLE evidence USING fts5(source UNINDEXED,url UNINDEXED,title,body,
                                                         locator UNINDEXED,batch UNINDEXED,content=records);
                INSERT INTO evidence(evidence) VALUES('rebuild');
                CREATE TABLE 'evidence_content'(id INTEGER PRIMARY KEY, c0, c1, c2, c3, c4, c5);
            """)
            self.assertFalse(module["standard_content"](db))
            result = module["lookup"](db, args, '"atlas"')
            self.assertEqual(result["hits"][0]["locator"], "line 1")
            db.set_authorizer(lambda op, table, *rest: sqlite3.SQLITE_DENY
                              if op == sqlite3.SQLITE_READ and table in ("sqlite_master", "sqlite_schema")
                              else sqlite3.SQLITE_OK)
            with self.assertRaises(sqlite3.DatabaseError):
                module["lookup"](db, args, '"atlas"')

    def test_ranked_local_formats_only_finalists(self):
        import runpy
        from types import SimpleNamespace
        from unittest.mock import patch

        # Every new row wins a tie on locator. Count actual snippet calls,
        # including the extra match used to report more results.
        self.load("notes", b"ledger volume\n")
        module = runpy.run_path(str(tool))
        lookup = module["lookup"]
        args = SimpleNamespace(local=True, batch="tree", source="notes", limit=3, after=None)
        with closing(sqlite3.connect(self.db)) as db:
            db.execute("DELETE FROM evidence")
            db.executemany("INSERT INTO evidence(rowid,source,url,title,body,locator,batch) "
                           "VALUES(?,'notes',NULL,'',?,?,'tree')",
                           ((251 - n, f"ledger volume {n}", f"line {n:03}") for n in range(250, 0, -1)))
            db.execute("INSERT INTO evidence VALUES('notes',NULL,'','ledger','line 000','other')")
            db.execute("INSERT INTO evidence VALUES('csv',NULL,'','ledger','row 0','tree')")
            seen = []
            db.create_function("mark", 1, lambda key: seen.append(key) or chr(1))
            traced = module["EXCERPT"].replace("char(1)", "mark(rowid)")
            with patch.dict(lookup.__globals__, EXCERPT=traced):
                result = lookup(db, args, '"ledger"')
                self.assertTrue(result["more"])
                self.assertEqual([h["locator"] for h in result["hits"]], ["line 001", "line 002", "line 003"])
                self.assertEqual(result["hits"][0]["excerpt"], "[ledger] volume 1")
                self.assertLessEqual(len(seen), args.limit + 1)
                self.assertTrue({250, 249, 248} <= set(seen) <= {250, 249, 248, 247})
                seen.clear()
                single = lookup(db, args, '"volume 100"')
                self.assertEqual(seen, [151])
                self.assertFalse(single["more"])
                self.assertEqual(single["hits"][0]["excerpt"], "ledger [volume 100]")

    def test_ranked_excerpts_share_the_selection_snapshot(self):
        import runpy
        from types import SimpleNamespace
        from unittest.mock import patch

        self.load("notes", b"ledger before\n" * 5)
        module = runpy.run_path(str(tool))
        lookup = module["lookup"]
        args = SimpleNamespace(local=True, batch=None, source=None, limit=3, after=None)
        with closing(sqlite3.connect(self.db)) as writer:
            writer.execute("PRAGMA journal_mode=WAL")
            def mark(key):
                if key == 1:
                    with writer:
                        writer.execute("UPDATE evidence SET body='ledger after'")
                return chr(1)

            traced = module["EXCERPT"].replace("char(1)", "mark(rowid)")
            with module["open_db"](self.db, False, True) as reader:
                reader.create_function("mark", 1, mark)
                with patch.dict(lookup.__globals__, EXCERPT=traced):
                    hits = lookup(reader, args, '"ledger"')["hits"]
        self.assertEqual([h["excerpt"] for h in hits], ["[ledger] before"] * 3)
        self.assertEqual(self.cli("search", "--local", "ledger")["hits"][0]["excerpt"], "[ledger] after")

    def test_ranked_ties_ignore_private_pointer_metadata(self):
        # GEDCOM stores internal link information in the URL column. The
        # public URL used to break ties must be NULL even during selection.
        self.load("gedcom", b"0 HEAD\n0 @A@ INDI\n1 NOTE ledger\n0 @B@ INDI\n1 NOTE ledger\n"
                            b"0 @C@ INDI\n1 FAMC ledger\n0 @D@ INDI\n1 FAMC ledger\n0 TRLR\n")
        result = self.cli("search", "--local", "ledger", "--limit", "2")
        self.assertEqual([(h["locator"], h["url"]) for h in result["hits"]], [("@A@", None), ("@B@", None)])
        self.assertTrue(result["more"])

    def test_ranking(self):
        self.cli(
            "add",
            "site",
            doc={
                "status": 200,
                "title": "Piano repair",
                "final_url": "https://zzz.example.org/tools",
                "markdown": "workshop",
            },
        )
        self.cli("add", "music", doc=clip)
        self.assertEqual(self.cli("search", "piano")["hits"][0]["source"], "web")

    def test_prose_credentials_and_comment_links(self):
        text = 'The token budget governs context.\n{"password":"secretvalue"}\n[x](//example.org/article?utm_source=campaign)'
        data = [dict(title="citation", snippet=text, url=post + "topic/" + c + "/") for c in ("c1", "c2")]
        self.cli("add", "comments", doc={"hits": data})
        hits = self.cli("search", "token budget")["hits"]
        self.assertEqual({x["url"] for x in hits}, {post + "_/c1/", post + "_/c2/"})
        for fragment in (b"secretvalue", b"utm_source"):
            self.assertNotIn(fragment, self.db.read_bytes())
        self.cli("add", "long", doc={"hits": [dict(data[0], snippet="a-" * 500000)]})


class Semantic(unittest.TestCase):
    script = Path(__file__).resolve().parents[1]/"crates/lss-cli/src/local/semantic.py"
    request = {"queries": ["repair", "night"], "text": "/a~1b/~0/0", "limit": 2}

    class Fake:
        def tokens(self, text):
            return [1012 if t == "." else t for t in text.replace("x", "x ").split()]

        def scorer(self, queries):
            return lambda batch: [[float(q[0] in ids) for q in queries] for ids in batch]

    @classmethod
    def setUpClass(cls):
        import runpy
        cls.module = runpy.run_path(str(cls.script))

    def scan(self, rows, req=None):
        import io
        stream = io.BytesIO(json.dumps(req or self.request).encode()+b"\n"+rows)
        return self.module["search"](stream, self.Fake)

    def test_sentence_ranges_and_overlap(self):
        spans = self.module["spans"]
        ids = list(range(126))+[1012, 55, 56, 57, 58, 999]
        self.assertEqual(list(spans(ids, False)), [(0, ids[:126]), (94, ids[94:])])
        self.assertEqual(list(spans(ids, True)), [(0, ids[:126]), (94, ids[94:]), (127, tuple(ids[127:]))])
        self.assertEqual(list(spans(ids[:126], True)), [(0, ids[:126])])

        # A distinct sentence is a separate budget unit even if it coincides with a full window.
        self.assertEqual(len(list(spans([1]*125+[1012, 2], True))), 3)

    def test_sentence_budget(self):
        pair = b'{"a/b":{"~":["a b c d . a b c e ."]}}\n'
        single = b'{"a/b":{"~":["a"]}}\n'
        on = self.request | dict(sentences=True)
        self.assertEqual(self.scan(pair*16667)["windows"], 16667)
        self.assertEqual(self.scan(pair*16667, self.request | dict(sentences=False))["windows"], 16667)
        self.assertEqual(self.scan(pair*16666+single*2, on)["windows"], 50000)
        with self.assertRaises(self.module["Invalid"]):
            self.scan(pair*16667, on)
        self.assertEqual(self.scan(single*50000)["rows"], 50000)
        with self.assertRaises(self.module["Invalid"]):
            self.scan(single*50000+b'{}')

    def test_input_bounds(self):
        import io
        req = json.dumps(self.request).encode()
        valid = b'{"a/b":{"~":["'+b'a'*16384+b'"]}}'
        padded = valid.ljust((1 << 20)-1)+b"\n"
        search = self.module["search"]
        self.assertEqual(search(io.BytesIO(req.ljust(32767)+b"\n"+padded), self.Fake)["rows"], 1)
        with self.assertRaises(self.module["Invalid"]):
            search(io.BytesIO(req.ljust(32768)+b"\n"+valid), self.Fake)
        with self.assertRaises(self.module["Invalid"]):
            self.scan(b" "+padded)
        class Rows:
            def __init__(self, extra):
                self.lines = iter([req+b"\n"]+[padded]*64+extra)
            def readline(self, _):
                return next(self.lines, b"")
        self.assertEqual(search(Rows([]), self.Fake)["rows"], 64)
        with self.assertRaises(self.module["Invalid"]):
            search(Rows([b"{}"]), self.Fake)

    def test_rounded_ties(self):
        import io
        class Almost(self.Fake):
            def scorer(self, queries):
                return lambda batch: [[0.4512341 if ids[0] == "a" else 0.4512344] for ids in batch]
        data = b'{"queries":["q"],"text":"/s"}\n{"s":"a '+b'x'*127+b'"}\n{"s":"b"}'
        hits = self.module["search"](io.BytesIO(data), Almost)["results"][0]["hits"]
        self.assertEqual([hit["row"] for hit in hits], [1, 2])
        self.assertEqual(hits[0], dict(row=1, start=0, end=126, score=0.451234))

    def test_stream_order_and_overlapping_tail(self):
        # A row straddles two scoring blocks. A repeated hit must not crowd out another row.
        docs = ["repair", "x"*12100+"night", "repair", "night"]
        rows = b"".join(json.dumps({"a/b": {"~": [s]}}).encode()+b"\n" for s in docs)
        r = self.scan(rows)
        self.assertFalse(r["partial"])
        self.assertGreater(r["windows"], 128)
        first, second = r["results"]
        self.assertEqual([[h["row"] for h in q["hits"]] for q in (first, second)], [[1, 3], [2, 4]])
        self.assertEqual(second["hits"][0]["end"], 12101)
        self.assertNotIn("repair", json.dumps(r))
        self.assertEqual(self.scan(rows+b'{"partial":true}')["partial_rows"], 1)
        skipped = self.scan(rows+b'{}\n{"a/b":{"~":[1]}}\n{"a/b":{"~":[" "]}}')
        self.assertEqual(skipped["skipped"], 3)
        self.assertTrue(skipped["partial"])

    def test_private_invalid_input(self):
        valid = b'{"a/b":{"~":["PRIVATE"]}}\n'
        for tail in (b'{} garbage', b'{"a":1,"\\u0061":2}', b'\xff', b'{"n":1e999}',
                     b'{"v":"'+b'x'*(1 << 20)+b'"}', b'{"a/b":{"~":["'+b'x'*16385+b'"]}}'):
            with self.assertRaises((self.module["Invalid"], ValueError)):
                self.scan(valid+tail)
        for update in (dict(limit=True), dict(limit=11), dict(text="a"), dict(text="/~9"),
                       dict(queries=[" "]), dict(queries=["x"]*17), dict(queries=["x "*127]),
                       dict(extra="PRIVATE"), dict(text="/a~1b/~0/00")):
            with self.assertRaises((self.module["Invalid"], ValueError)):
                self.scan(valid, self.request | update)

    def test_controls_before_loading(self):
        import io
        for update in (dict(rerank=1), dict(sentences=1), dict(text="/~9"), dict(text="/a\x00"), dict(queries=["a\x00b"])):
            data = json.dumps(self.request | update).encode()+b"\n{}"
            with self.assertRaises(self.module["Invalid"]):
                self.module["search"](io.BytesIO(data), lambda: self.fail("loaded model"))

    def test_runtime_version(self):
        from types import SimpleNamespace
        module = SimpleNamespace(__version__="0.22.2", Tokenizer=SimpleNamespace(from_buffer=bytes))
        load = self.module["load_tokenizer"]
        self.assertEqual(load(module, b"test"), b"test")
        module.__version__ = "0.22.1"
        with self.assertRaises(self.module["Invalid"]):
            load(module, b"test")

    @unittest.skipUnless(os.name == "posix", "Unix model inputs")
    def test_pinned_assets_only(self):
        with tempfile.TemporaryDirectory() as root:
            env = dict(os.environ, LSS_MODEL_DIR=root)
            cmd = [sys.executable, "-IB", self.script]
            pins = json.loads(subprocess.check_output([*cmd, "models"], env=env))
            name = "minilm-tokenizer.json"
            target = Path(root)/name
            import hashlib
            self.module["MODELS"]["small"] = dict(bytes=4, sha256=hashlib.sha256(b"test").hexdigest())
            small = Path(root)/"small"
            small.write_bytes(b"test")
            asset = self.module["asset"]
            self.assertEqual(asset(Path(root), "small"), b"test")
            small.write_bytes(b"best")
            with self.assertRaises(self.module["Invalid"]):
                asset(Path(root), "small")
            small.unlink()
            target.write_bytes(b"test")
            small.symlink_to(target)
            with self.assertRaises(OSError):
                asset(Path(root), "small")
            target.unlink()
            for kind in ("corrupt", "fifo", "symlink"):
                if kind == "corrupt":
                    target.write_bytes(bytes(pins[name]["bytes"]))
                elif kind == "fifo":
                    os.mkfifo(target)
                else:
                    target.symlink_to(self.script)
                p = subprocess.run(cmd, env=env, input=json.dumps(self.request).encode()+b'\n{"PRIVATE":1}',
                                   capture_output=True, timeout=5)
                self.assertEqual(p.returncode, 2)
                self.assertEqual(list(json.loads(p.stdout)), ["error"])
                self.assertNotIn(b"PRIVATE", p.stdout+p.stderr)
                self.assertNotIn(os.fsencode(root), p.stdout+p.stderr)
                target.unlink()


    def test_distinct_selected_text_and_row_numbers(self):
        req = self.request | dict(distinct=True, limit=10)
        row = '{"a/b":{"~":["café"]}}\n'.encode()
        later = b'{"a/b":{"~":["caf\\u00e9"]},"partial":true,"id":2}\n'
        variants = ['cafe\u0301', 'CAFÉ', 'café ', 'café.']
        other = b"".join(json.dumps({"a/b":{"~":[v]}}).encode()+b"\n" for v in variants)
        blank = b'{"a/b":{"~":[" "]}}\n'
        data = row+later+blank*2+other
        report = self.scan(data, req)
        self.assertEqual((report["rows"], report["duplicates"], report["skipped"],
                          report["partial_rows"], report["windows"]), (8, 1, 2, 1, 5))
        self.assertEqual([h["row"] for h in report["results"][0]["hits"]], [1, 5, 6, 7, 8])
        self.assertTrue(self.scan(row+later, req)["partial"])
        self.assertFalse(self.scan(row*2, req)["partial"])
        self.assertEqual(self.scan(row, req)["duplicates"], 0)
        self.assertEqual(self.scan(data), self.scan(data, self.request | dict(distinct=False)))
        self.assertNotIn("duplicates", self.scan(data))
        for bad in (row*2+b'{"a":1,"a":2}', row*50001):
            with self.assertRaises(self.module["Invalid"]):
                self.scan(bad, req)

    def test_distinct_before_embedding_and_shortlist(self):
        import io
        calls = []
        class Encoder(self.Fake):
            def passage(self, text):
                calls.append(text)
                return [text], [(0, len(text))]
        class Rank:
            def score(self, q, passage):
                return float(passage == "answer")
        req = dict(queries=["trap"], text="/t", limit=1, sentences=True, rerank=True)
        rows = b'{"t":"trap"}\n'*140+b'{"t":"answer"}'
        def run(flag, factory):
            stream = io.BytesIO(json.dumps(dict(req, distinct=flag)).encode()+b"\n"+rows)
            return self.module["search"](stream, factory, Rank)
        for bad in (1, None, "true", [], {}):
            with self.assertRaises(self.module["Invalid"]):
                run(bad, lambda: self.fail("loaded model for bad control"))
        self.assertEqual(run(False, Encoder)["results"][0]["hits"][0]["row"], 1)
        calls.clear()
        result = run(True, Encoder)
        self.assertEqual(calls, ["trap", "answer"])
        self.assertEqual(result["duplicates"], 139)
        self.assertEqual(result["results"][0]["hits"][0]["row"], 141)
        self.assertNotIn("trap", json.dumps(result))

    def test_shortlist_precedes_limit_and_output_stays_private(self):
        import io
        calls = []

        class Encoder(self.Fake):
            def tokens(self, text):
                return [text]

            def passage(self, text):
                return self.tokens(text), [(0, len(text))]

        class Rank:
            def score(self, q, passage):
                calls.append((q, passage))
                return float(passage in {"ÉCOLE", "excluded"})

        docs = ["direct"]*8+["wrong", "ÉCOLE", "excluded"]
        data = b"".join(json.dumps({"t": t}).encode()+b"\n" for t in docs)+b'{"partial":true}'
        req = dict(queries=["direct"]*16, text="/t", limit=1)
        def run(**kwargs):
            stream = io.BytesIO(json.dumps(req | kwargs).encode()+b"\n"+data)
            return self.module["search"](stream, Encoder, Rank)

        baseline = run()
        self.assertEqual(baseline, run(rerank=False))
        self.assertEqual(calls, [])
        self.assertEqual(baseline["results"][0]["hits"][0]["row"], 1)
        report = run(rerank=True)
        self.assertEqual(calls, [("direct", t) for t in docs[:10]]*16)
        self.assertTrue(report["partial"])
        self.assertEqual((report["skipped"], report["partial_rows"]), (1, 1))
        for result in report["results"]:
            self.assertEqual(result["hits"], [dict(row=10, score=0, rerank_score=1, start=0, end=1)])
        self.assertNotIn("direct", json.dumps(report))
        self.assertNotIn("ÉCOLE", json.dumps(report, ensure_ascii=False))
        hits = run(rerank=True, limit=4)["results"][0]["hits"]
        self.assertEqual([h["row"] for h in hits], [10, 1, 2, 3])

    def test_rerank_window_and_pair_limits(self):
        from types import SimpleNamespace
        from unittest.mock import patch
        excerpt = self.module["excerpt"]
        self.assertEqual(excerpt("🌊 Zürich café.", [(0, 1), (2, 8), (9, 13), (13, 14)], 1, 3),
                         "Zürich café")
        for offsets in [[(-1, 1)], [(2, 1)], [(0, 10)], []]:
            with self.assertRaises(self.module["Invalid"]):
                excerpt("secret", offsets, 0, 1)

        cls = self.module["Reranker"]
        rank = object.__new__(cls)
        rank.tokenizer = SimpleNamespace(encode=lambda q, p: SimpleNamespace(ids=[0]*p))
        fake = SimpleNamespace(array=lambda ids, dtype: ids, ones_like=lambda ids: ids, int64=int)
        calls = []
        class Output:
            shape = (1, 1)
            value = 0.2345671
            def __getitem__(self, key):
                return self.value
        def infer(_, inputs):
            calls.append([len(row) for row in inputs["input_ids"]])
            return [Output()]
        rank.model = SimpleNamespace(run=infer)
        with patch.dict(sys.modules, numpy=fake):
            self.assertEqual(rank.score("q", 500), 0.234567)
            with self.assertRaises(self.module["Invalid"]):
                rank.score("q", 501)
            self.assertEqual(calls, [[500]])
            for Output.value, Output.shape in [(float("nan"), (1, 1)), (0.5, (1, 2))]:
                with self.assertRaises(self.module["Invalid"]):
                    rank.score("q", 20)

    def test_rerank_pins(self):
        out = subprocess.check_output([sys.executable, "-IB", self.script, "models", "rerank"])
        self.assertEqual(set(json.loads(out)), {"bread.onnx", "bread-tokenizer.json"})

    if os.getenv("LSS_TEST_RERANK_BIN"):
        def test_real_answer_rank(self):
            cases = [
                ('Which airport suspended arrivals due to fog?',
                 'Poor visibility halted incoming flights at Northport airfield.',
                 'Fog caused vehicles to slow on the airport road.'),
                ('What prevents students from switching to Linux?',
                 'College users stay on Windows because their required exam software cannot run on Linux.',
                 'Students described switching to Linux as an easy choice.'),
                ('Where can I borrow a bicycle at no cost?',
                 'The waterfront kiosk lends bikes without charging a rental fee.',
                 'A new bicycle shop opened opposite the free parking lot.'),
                ('What caused the reservoir to overflow?',
                 'Record rainfall pushed the lake above the top of the dam.',
                 'The reservoir overflow drain is cleaned each year.'),
                ('Who is exempt from paying the application fee?',
                 'Low-income applicants can submit requests at no charge.',
                 'All other applicants pay the fee before submitting their application.'),
                ('When are meeting minutes made public?',
                 'The council publishes its written proceedings a week after each session.',
                 'The meeting starts at noon and is open to the public.'),
                ('Did the publication correct its original statistics?',
                 'The journal issued an erratum replacing its initial numerical results.',
                 'The statistics department launched a publication last month.'),
                ('Where are historical ship passenger lists kept?',
                 'City archives hold the original manifests for all vessels arriving before 1910.',
                 'The ship has a waiting list for passengers on the next cruise.'),
                ('Where do I get the raw observations for this experiment?',
                 'The authors deposited the unprocessed measurements in the university data repository.',
                 'The experiment involved 320 observations and a summary of their mean.'),
                ('What closes the trail each spring?',
                 'The park bans hiking on this path during nesting season to protect breeding birds.',
                 'The trail is open for the spring festival.'),
                ('Which parcels were sold below assessed value?',
                 'Lot 44 changed hands for less than its official tax valuation.',
                 'The parcels sold at prices above their assessed values.'),
                ('Can the images be used in commercial products?',
                 'The photographer permits reuse of all photographs in goods offered for sale.',
                 'A sample of commercial products was used to test image quality.'),
            ]
            def recall(enabled, copies=1, distinct=False):
                rows = [dict(s=d) for _, good, other in cases for d in [good]+[other]*copies]
                header = dict(queries=[q for q, _, _ in cases], text="/s", limit=3, rerank=enabled)
                if distinct:
                    header["distinct"] = True
                out = subprocess.check_output([os.environ["LSS_TEST_RERANK_BIN"], "local", "semantic"],
                                              input="\n".join(map(json.dumps, [header]+rows)).encode(), timeout=60)
                report = json.loads(out)
                results = report["results"]
                self.assertEqual(len(results), len(cases))
                if distinct:
                    self.assertEqual(report["duplicates"], (copies-1)*len(cases))
                return [sum((copies+1)*i+1 in [h["row"] for h in r["hits"][:k]] for i, r in enumerate(results))
                        for k in (1, 3)]
            before, after = recall(False), recall(True)
            self.assertGreater(after[0], before[0])
            self.assertGreaterEqual(after[0], 9)
            self.assertEqual(after[1], len(cases))
            crowded = recall(True, copies=12)
            restored = recall(True, copies=12, distinct=True)
            self.assertGreater(restored[1], crowded[1])
            self.assertEqual(restored, after)

    if os.getenv("LSS_TEST_SEMANTIC_BIN"):
        def test_real_paraphrases_and_late_evidence(self):
            queries = ["Who paid to fix the bridge?", "How do I extend a book loan online?"]
            rows = ["The municipality funded restoration of the damaged bridge.",
                    "The bridge inspector announced the repairs would take three weeks.",
                    "A library card is valid for two years. "*80 +
                    "Overdue books can be renewed on the website by signing into your account.",
                    "Use your account online to reserve a seat in the reading room."]
            data = [dict(queries=queries, text="/t", limit=1, sentences=True)] + [dict(t=t) for t in rows]
            response = subprocess.check_output(
                [os.environ["LSS_TEST_SEMANTIC_BIN"], "local", "semantic"],
                input="\n".join(map(json.dumps, data)).encode(), timeout=45)
            first, second = [r["hits"][0] for r in json.loads(response)["results"]]
            self.assertEqual([first["row"], second["row"]], [1, 3])
            self.assertEqual((second["start"], second["end"]), (720, 735))
            self.assertNotIn(b"bridge", response)


if __name__ == "__main__":
    unittest.main()

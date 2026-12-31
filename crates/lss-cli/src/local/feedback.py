"""Compare literal phrase coverage in approved public feedback, entirely on stdin."""
import json
import re
import sys
import unicodedata


def require(condition):
    if not condition:
        raise ValueError


def unique(pairs):
    result = dict(pairs)
    require(len(result) == len(pairs))
    return result


def folded(value):
    require(isinstance(value, str))
    if value.isascii():
        # ASCII is already NFC. Only tab, LF and CR are allowed controls.
        require(not re.search(r"[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]", value))
        return value.lower()
    # Bound canonical reordering work before calling normalize on untrusted strings.
    marks = 0
    for char in value:
        kind = unicodedata.category(char)
        require(kind not in ("Cc", "Cf", "Cs") or char in "\t\r\n")
        marks = marks + 1 if kind.startswith("M") else 0
        require(marks <= 32)
    return unicodedata.normalize("NFC", unicodedata.normalize("NFC", value).casefold())


def words(value):
    value = folded(value)
    if value.isascii():
        tokens = re.findall("[a-z0-9]+", value)
        require(tokens)
        return tokens
    # Python's regular expression word class drops combining marks, including vowels.
    tokens, token = [], []
    for char in value:
        if char.isalnum() or (token and unicodedata.category(char).startswith("M")):
            token.append(char)
        elif token:
            tokens.append("".join(token))
            token.clear()
    if token:
        tokens.append("".join(token))
    require(tokens)
    return tokens


def index(groups):
    require(isinstance(groups, dict) and 1 <= len(groups) <= 24)
    root = {}
    for name, phrases in groups.items():
        require(re.fullmatch("[a-z][a-z0-9_-]{0,39}", name))
        require(isinstance(phrases, list) and 1 <= len(phrases) <= 12)
        for phrase in phrases:
            require(isinstance(phrase, str) and len(phrase) <= 128)
            tokens = words(phrase)
            require(len(tokens) <= 12)
            node = root
            for word in tokens:
                node = node.setdefault(word, {})
            node.setdefault(None, set()).add(name)
    return root


def matches(root, tokens):
    found = set()
    for start in range(len(tokens)):
        node = root
        for pos in range(start, len(tokens)):
            node = node.get(tokens[pos])
            if node is None:
                break
            if None in node:
                found.update(node[None])
    return found


class Counts:
    def __init__(self):
        self.rows = self.distinct = 0
        self.sources = set()
        self.examples = []

    def add(self, row, source, first):
        self.rows += 1
        if source:
            self.sources.add(source)
        if first:
            self.distinct += 1
            if len(self.examples) < 3:
                self.examples.append(row)

    def report(self):
        return dict(rows=self.rows, distinct_texts=self.distinct, sources=len(self.sources),
                    example_rows=self.examples,
                    review_repetition=self.rows >= 10 and self.distinct * 2 <= self.rows)


def analyze():
    require(len(sys.argv) == 1)
    stream = sys.stdin.buffer
    header = stream.readline(65537)
    require(len(header) <= 65536)
    request = json.loads(header.decode(), object_pairs_hook=unique)
    require(isinstance(request, dict) and request.keys() == {"groups"})
    root = index(request["groups"])
    issues = {name: Counts() for name in request["groups"]}
    sample, unmatched = Counts(), Counts()
    seen = {}
    size = len(header)
    while raw := stream.readline(16385):
        size += len(raw)
        require(len(raw) <= 16384 and size <= 8 * 1024 * 1024 and sample.rows < 20000)
        record = json.loads(raw.decode(), object_pairs_hook=unique)
        require(isinstance(record, dict) and record.keys() <= {"text", "source"})
        source = record.get("source", "")
        require(isinstance(source, str) and len(source) <= 64)
        source = " ".join(folded(source).split())
        tokens = words(record["text"])
        key = " ".join(tokens)
        first = key not in seen
        if first:
            seen[key] = matches(root, tokens)
        row = sample.rows + 1
        sample.add(row, source, first)
        if not seen[key]:
            unmatched.add(row, source, first)
        for name in seen[key]:
            issues[name].add(row, source, first)

    ranking = sorted(issues, key=lambda name: (-issues[name].distinct, name))
    return dict(sample=sample.report(), unmatched=unmatched.report(),
                groups=[dict(group=name, **issues[name].report()) for name in ranking],
                limits="Overlapping phrase mentions in this sample only. Check context and "
                       "negation. Repetition alone cannot establish automation or cause.")


result = json.dumps(analyze(), separators=(",", ":"))
require(len(result) < 8192)
sys.stdout.buffer.write(result.encode("ascii") + b"\n")

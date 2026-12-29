"""Find passages for multiple questions in one offline CPU scan."""
import hashlib
import heapq
import itertools
import json
import math
import os
import re
import stat
import sys
import unicodedata
from pathlib import Path

BASE = "https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2/resolve/1110a243fdf4706b3f48f1d95db1a4f5529b4d41/"
MODELS = {
    "minilm-tokenizer.json": dict(url=BASE+"tokenizer.json", bytes=466247,
        sha256="be50c3628f2bf5bb5e3a7f17b1f74611b2561a3a27eeab05e5aa30f411572037"),
    "minilm.onnx": dict(url=BASE+"onnx/model.onnx", bytes=90405214,
        sha256="6fd5d72fe4589f189f8ebc006442dbb529bb7ce38f8082112682524616046452"),
}
RANK_BASE = "https://huggingface.co/mixedbread-ai/mxbai-rerank-xsmall-v1/resolve/b5c6e9da73abc3711f593f705371cdbe9e0fe422/"
RANK_MODELS = {
    "bread-tokenizer.json": dict(url=RANK_BASE+"tokenizer.json", bytes=8649139,
        sha256="305674b4d785287feecfb5f73f24aa75e9b57c87c579cfe24fbd207987d4b4c4"),
    "bread.onnx": dict(url=RANK_BASE+"onnx/model_quantized.onnx", bytes=87245802,
        sha256="15ef19a6de90be7d52b627f2c784107bd806e64826450f41fb75fa4f0179ab30"),
}
BAD = "Check queries, text pointer, JSONL objects and input limits in docs/datasets.md."
SETUP = "Check Unix, LSS_MEDIA_PYTHON packages and LSS_MODEL_DIR against local semantic models."


class Invalid(Exception):
    pass


def require(valid, message=BAD):
    if not valid:
        raise Invalid(message)


def asset(folder, name):
    pin = RANK_MODELS[name] if name in RANK_MODELS else MODELS[name]
    with os.fdopen(os.open(folder/name, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW), "rb") as f:
        info = os.fstat(f.fileno())
        require(stat.S_ISREG(info.st_mode) and info.st_size == pin["bytes"], SETUP)
        data = f.read(pin["bytes"]+1)
    require(hashlib.sha256(data).hexdigest() == pin["sha256"], SETUP)
    return data


def load_tokenizer(module, data):
    require(module.__version__ == "0.22.2", SETUP)
    return module.Tokenizer.from_buffer(data)


class Runtime:
    def __init__(self, name):
        folder = Path(os.environ.get("LSS_MODEL_DIR", ""))
        require(folder.is_absolute(), SETUP)
        tokenizer = asset(folder, name+"-tokenizer.json")
        model = asset(folder, name+".onnx")
        os.environ.update(OPENBLAS_NUM_THREADS="1", TOKENIZERS_PARALLELISM="false")
        import tokenizers
        import onnxruntime as ort
        self.tokenizer = load_tokenizer(tokenizers, tokenizer)
        self.tokenizer.no_truncation()
        self.tokenizer.no_padding()
        options = ort.SessionOptions()
        options.intra_op_num_threads = 4
        options.inter_op_num_threads = 1
        self.model = ort.InferenceSession(model, options, providers=["CPUExecutionProvider"])


class Reranker(Runtime):
    def __init__(self):
        super().__init__("bread")

    def score(self, question, passage):
        # Dynamic quantization can depend on other inputs in the same batch.
        import numpy as np
        pair = self.tokenizer.encode(question, passage).ids
        require(0 < len(pair) <= 500, "Shorten the question or passage to 500 reranker tokens combined.")
        ids = np.array([pair], dtype=np.int64)
        outputs = self.model.run(None, dict(input_ids=ids, attention_mask=np.ones_like(ids)))
        require(len(outputs) == 1 and outputs[0].shape == (1, 1), SETUP)
        value = float(outputs[0][0, 0])
        require(math.isfinite(value), SETUP)
        return round(value, 6)


class Encoder(Runtime):
    def __init__(self):
        super().__init__("minilm")

    def passage(self, text):
        encoded = self.tokenizer.encode(text, add_special_tokens=False)
        return encoded.ids, encoded.offsets

    def tokens(self, text):
        return self.tokenizer.encode(text, add_special_tokens=False).ids

    def vectors(self, batch):
        import numpy as np
        ids = np.zeros((len(batch), max(map(len, batch))+2), dtype=np.int64)
        mask = np.zeros_like(ids)
        for i, tokens in enumerate(batch):
            ids[i, :len(tokens)+2] = [101, *tokens, 102]  # pinned CLS and SEP
            mask[i, :len(tokens)+2] = 1
        states, = self.model.run(None, dict(input_ids=ids, attention_mask=mask,
                                            token_type_ids=np.zeros_like(ids)))
        # L2 normalization cancels the mean's positive token count divisor.
        pooled = (states * mask[:, :, None]).sum(axis=1)
        norms = np.linalg.norm(pooled, axis=1, keepdims=True)
        require(np.isfinite(norms).all() and (norms > 0).all(), SETUP)
        return pooled / norms

    def scorer(self, queries):
        questions = self.vectors(queries).T
        return lambda batch: (self.vectors(batch) @ questions).clip(-1, 1).tolist()


def unique(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs))
    return obj


def finite(number):
    value = float(number)
    require(math.isfinite(value))
    return value


def record(line, cap):
    require(len(line) <= cap)
    obj = json.loads(line.decode("utf8"), object_pairs_hook=unique,
                     parse_constant=finite, parse_float=finite)
    require(isinstance(obj, dict))
    return obj


def select(value, path):
    for key in path:
        if isinstance(value, dict):
            value = value.get(key)
        elif isinstance(value, list) and re.fullmatch("0|[1-9][0-9]{0,6}", key) and int(key) < len(value):
            value = value[int(key)]
        else:
            return None
    return value


def spans(ids, sentences):
    # Keep full context across sentence boundaries. Also score shorter units so
    # a single relevant sentence can surface inside unrelated boilerplate.
    for start in range(0, len(ids), 94):
        yield start, ids[start:start+126]
        if start + 126 >= len(ids):
            break
    if not sentences:
        return
    seen = set()
    start = 0
    for end, token in enumerate(ids, 1):
        if token in (1012, 999, 1029) or end == len(ids):  # . ! ?
            if 5 <= end-start <= 126 and end-start < len(ids):
                sentence = tuple(ids[start:end])
                if sentence not in seen:
                    seen.add(sentence)
                    yield start, sentence
            start = end


def excerpt(text, offsets, start, end):
    require(0 <= start < end <= len(offsets), SETUP)
    left, right = offsets[start][0], offsets[end-1][1]
    require(0 <= left < right <= len(text), SETUP)
    return text[left:right]


def windows(stream, path, encoder, report, sentences, rerank, distinct):
    seen = set()
    if distinct:
        report["duplicates"] = 0
    size = 0
    while line := stream.readline((1 << 20)+1):
        size += len(line)
        report["rows"] += 1
        require(size <= 64 << 20 and report["rows"] <= 50000)
        obj = record(line, 1 << 20)
        report["partial_rows"] += obj.get("partial") is True
        text = select(obj, path)
        if isinstance(text, str):
            raw = text.encode("utf8")
            require(len(raw) <= 16384)
            if distinct:
                digest = hashlib.sha256(raw).digest()
                if digest in seen:
                    report["duplicates"] += 1
                    continue
            if rerank:
                ids, offsets = encoder.passage(text)
                require(len(ids) == len(offsets), SETUP)
            else:
                ids = encoder.tokens(text)
        else:
            ids = []
        if not ids:
            report["skipped"] += 1
            continue
        # Only searchable rows can represent later copies of the same text.
        if distinct:
            seen.add(digest)
        for start, chunk in spans(ids, sentences):
            report["windows"] += 1
            require(report["windows"] <= 50000)
            passage = excerpt(text, offsets, start, start+len(chunk)) if rerank else None
            yield report["rows"], start, chunk, passage


def scored(items, score):
    # Batch similar lengths to reduce padding, then restore stream order so
    # each source row still contributes at most one hit per question.
    while block := list(itertools.islice(items, 128)):
        values = dict.fromkeys(tuple(ids) for _, _, ids, _ in block)
        order = sorted(values, key=len)
        for pos in range(0, len(order), 16):
            batch = order[pos:pos+16]
            values.update(zip(batch, score(batch), strict=True))
        for row, start, ids, passage in block:
            yield row, start, start+len(ids), values[tuple(ids)], passage


def ranked(heap, question, limit, reranker):
    hits = []
    for value, row, start, end, passage in sorted(heap, reverse=True):
        hit = dict(row=-row, score=value, start=-start, end=end)
        if reranker:
            hit["rerank_score"] = reranker.score(question, passage)
        hits.append(hit)
    if reranker:
        # Stable ties preserve the original cosine order.
        hits.sort(key=lambda hit: hit["rerank_score"], reverse=True)
    return hits[:limit]


def search(stream, factory=Encoder, rank_factory=Reranker):
    req = record(stream.readline(32769), 32768)
    require(req.keys() <= {"queries", "limit", "text", "sentences", "rerank", "distinct"})
    distinct = req.get("distinct", False)
    require(type(distinct) is bool)
    rerank = req.get("rerank", False)
    require(type(rerank) is bool)
    sentences = req.get("sentences", False)
    require(type(sentences) is bool)
    queries, ptr, limit = req.get("queries"), req.get("text"), req.get("limit", 5)
    require(type(limit) is int and 1 <= limit <= 10)
    require(isinstance(queries, list) and 1 <= len(queries) <= 16)
    require(all(isinstance(q, str) and q.strip() for q in queries))
    require(isinstance(ptr, str) and ptr.startswith("/") and not re.search(r"~(?![01])", ptr))
    require(all(unicodedata.category(c) not in ("Cc", "Cs", "Cf") for s in [ptr, *queries] for c in s))
    path = [key.replace("~1", "/").replace("~0", "~") for key in ptr[1:].split("/")]
    encoder = factory()
    tokens = [encoder.tokens(q) for q in queries]
    require(all(1 <= len(q) <= 126 for q in tokens))
    reranker = rank_factory() if rerank else None
    capacity = 10 if rerank else limit
    report = dict(rows=0, skipped=0, partial_rows=0, windows=0)
    heaps = [[] for _ in queries]
    items = windows(stream, path, encoder, report, sentences, rerank, distinct)
    for row, group in itertools.groupby(scored(items, encoder.scorer(tokens)), key=lambda item:item[0]):
        best = [(-2, 0, 0, 0)] * len(queries)
        for _, start, end, scores, passage in group:
            for i, value in enumerate(scores):
                require(math.isfinite(value), SETUP)
                best[i] = max(best[i], (round(value, 6), -row, -start, end, passage))
        for heap, hit in zip(heaps, best):
            heapq.heappush(heap, hit)
            if len(heap) > capacity:
                heapq.heappop(heap)
    require(report["windows"], "Supply at least one nonempty passage at the selected pointer.")
    report["partial"] = bool(report["skipped"] or report["partial_rows"])
    report["results"] = [
        dict(query=i, hits=ranked(heap, queries[i-1], limit, reranker))
        for i, heap in enumerate(heaps, 1)]
    return report


def main(args):
    if args == ["models", "rerank"]:
        return RANK_MODELS
    if args == ["models"]:
        return MODELS
    require(not args and os.name == "posix" and sys.version_info >= (3, 11), SETUP)
    require(not sys.stdin.isatty() and os.get_blocking(0), "Pipe JSONL through blocking stdin.")
    return search(sys.stdin.buffer)


if __name__ == "__main__":
    try:
        answer = main(sys.argv[1:])
    except Invalid as exc:
        answer = {"error": str(exc)}
    except (ValueError, RecursionError):
        answer = {"error": BAD}
    except Exception:
        answer = {"error": SETUP}
    print(json.dumps(answer, allow_nan=False))
    sys.exit(2 if "error" in answer else 0)

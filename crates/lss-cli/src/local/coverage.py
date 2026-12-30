class Occurrences:
    """One entry per distinct key. Remember the first valid split, not every pair."""
    def __init__(self):
        self.seen = {}
        self.missing = self.repeats = self.overlap = 0
        self.conflicts = []
        self.duplicates = []

    def add(self, key, part, row):
        if key is None:
            self.missing += 1
            return
        first = self.seen.get(key)
        if first is None:
            self.seen[key] = [row, part, row]
            return
        self.repeats += 1
        if len(self.duplicates) < 5:
            self.duplicates.append([first[0], row])
        if part is None or first[1] == -1:
            return
        if first[1] is None:
            first[1:] = [part, row]
        elif part != first[1]:
            self.overlap += 1
            first[1] = -1
            if len(self.conflicts) < 5:
                self.conflicts.append([first[2], row])

    def summary(self):
        return dict(distinct=len(self.seen), missing=self.missing, cross_split=self.overlap,
                    cross_split_examples=self.conflicts)


class Content:
    """Compare selected values without retaining source rows or labels."""
    def __init__(self, req, bad):
        self.paths = [pointer(x) for x in req["content"]]
        self.label = pointer(req["label"]) if "label" in req else None
        # Disjoint paths also prevent hashing a large subtree many times per row.
        paths = sorted(self.paths + ([self.label] if self.label else []))
        for left, right in zip(paths, paths[1:]):
            require(left != right[:len(left)], bad)
        self.items = Occurrences()
        self.labels = Occurrences() if self.label else None
        self.missing_labels = 0

    def add(self, row, part, index):
        values = [field(row, path) for path in self.paths]
        key = hashlib.sha256(encode(values)).digest() if all(map(present, values)) else None
        self.items.add(key, part, index)
        if self.labels:
            value = field(row, self.label)
            if not present(value):
                self.missing_labels += 1
            elif key is not None:
                # A different label for the same key needs the same first-pair
                # witness as a different split. Ignore rows with no label.
                self.labels.add(key, hashlib.sha256(encode(value)).digest(), index)

    def summary(self):
        result = self.items.summary()
        result.update(duplicate_rows=self.items.repeats, duplicate_examples=self.items.duplicates)
        if self.labels:
            result.update(missing_labels=self.missing_labels, conflicting_labels=self.labels.overlap,
                          conflicting_label_examples=self.labels.conflicts)
        return result

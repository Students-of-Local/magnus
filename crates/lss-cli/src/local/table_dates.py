def typed(value, op):
    if op in ("before", "since"):
        if re.fullmatch(r"[0-9]{4}-[0-9]{2}-[0-9]{2}", value):
            try:
                return date.fromisoformat(value)
            except ValueError:
                return None
    elif len(value) <= 128 and DECIMAL.fullmatch(value):
        return Decimal(value)
    return None


def civil(i, spec, columns):
    msg = "Use civil with calendar_column, since and optional before."
    require(isinstance(spec, dict) and spec.keys() <= {"calendar_column", "since", "before"}
            and all(isinstance(v, str) for v in spec.values()), msg)
    j = columns.get(spec.get("calendar_column"))
    lo = typed(spec.get("since", ""), "since")
    hi = typed(spec["before"], "before") if "before" in spec else None
    require(j is not None and i != j and lo and ("before" not in spec or hi and lo < hi), msg)

    def check(row):
        style, s = row[j], row[i]
        if len(style) > 9 or not style.isascii():
            return None
        if style.lower() == "gregorian":
            day = typed(s, "since")
        elif style.lower() == "julian" and re.fullmatch(r"[0-9]{4}-[0-9]{2}-[0-9]{2}", s):
            y, m, d = map(int, s.split("-"))
            try:
                # A leap template validates Feb 29 even in Julian century years.
                template = 1 if y % 4 else 4
                offset = (date(template, m, d) - date(template, 1, 1)).days
                # Julian Jan 1 of year 1 precedes Gregorian Jan 1 by two days.
                prior = y - 1
                day = date.fromordinal(365 * prior + prior // 4 - 1 + offset)
            except ValueError:
                return None
        else:
            return None
        return None if day is None else lo <= day and (hi is None or day < hi)
    return check

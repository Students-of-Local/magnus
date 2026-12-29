"""Find candidate landmarks from visible names, without a starting coordinate."""


def phrase(text):
    # A vowel sign or virama can distinguish two place names. Only strip
    # combining accents on Latin, Greek and Cyrillic letters.
    chars = []
    fold_accents = False
    for c in unicodedata.normalize("NFKD", text).casefold():
        if unicodedata.category(c).startswith("M"):
            if not (fold_accents and unicodedata.combining(c)):
                chars.append(c)
        else:
            fold_accents = unicodedata.name(c, "").startswith(("LATIN ", "GREEK ", "CYRILLIC "))
            chars.append(c if c.isalnum() else " ")
    return " " + " ".join("".join(chars).split()) + " "


def place_clues(path, req):
    require(type(req) is dict and req.keys() <= {"names", "radius_km", "limit"})
    names = req["names"]
    require(isinstance(names, list) and 2 <= len(names) <= 6)
    require(all(isinstance(s, str) and 1 <= len(s) <= 80 and s.isprintable()
                and any(c.isalnum() for c in s) for s in names))
    clues = [phrase(s) for s in names]
    require(all(s.strip() for s in clues) and len(set(clues)) == len(clues))
    radius = number(req["radius_km"], 0, 100)
    limit = req.get("limit", 3)
    require(radius > 0 and type(limit) is int and 1 <= limit <= 5)

    def identify(name):
        # Never join words across aliases or let one sign supply two clues.
        labels = [phrase(alias) for alias in name.split("/")]
        exact = [i for i, clue in enumerate(clues) if clue in labels]
        matches = exact or [i for i, clue in enumerate(clues) if any(clue in label for label in labels)]
        return (matches[0] if len(matches) == 1 else None), bool(exact)

    select = "SELECT line,name,latitude,longitude FROM places"
    # The folded index column also contains region and category. It serves
    # only as a cheap necessary condition before checking the name itself.
    token = fold(max(clues[0].split(), key=len))
    anchors = visits = 0
    leads = []
    with reading(path, {"places": SCHEMA}) as db:
        for line, name, lat, lon in db.execute(select+" WHERE instr(folded,?)", (token,)):
            anchor, exact = identify(name)
            if anchor != 0:
                continue
            anchors += 1
            require(anchors <= 256)
            distance = distance_from(lat, lon)
            nearest = {}
            for other, label, x, y in db.execute(select+OVERLAP, bounds(unit(lat, lon), radius)):
                visits += 1
                require(visits <= 100000)
                clue, _ = identify(label)
                if not clue:
                    continue
                km = distance(x, y)
                if km <= radius and (clue not in nearest or (km, other) < nearest[clue]):
                    nearest[clue] = km, other
            if len(nearest) == len(clues)-1:
                support = [nearest[i] for i in range(1, len(clues))]
                key = not exact, math.fsum(km for km, _ in support), line
                leads.append((key, lat, lon, support))

    hits = [dict(line=line, exact_name=not partial, latitude=lat, longitude=lon,
                 support=[dict(line=n, distance_km=round(km, 6)) for km, n in support])
            for (partial, _, line), lat, lon, support in sorted(leads)[:limit]]
    return dict(safety_notice=NOTICE, coordinates="reference_point_only", anchors=anchors,
                total=len(leads), more=len(leads) > limit, hits=hits)

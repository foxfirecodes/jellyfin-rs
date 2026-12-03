#!/usr/bin/env python3
"""Extract one-to-one episode ranges from the AniBridge v3 dataset."""

import argparse
import hashlib
import json
from pathlib import Path
import re

DEFAULT_OUTPUT = Path(__file__).resolve().parents[1] / "server/data/anilist-tvdb.tsv"


def interval(text):
    if not isinstance(text, str) or not re.fullmatch(r"[0-9]+(?:-[0-9]+)?", text):
        return None
    start, _, end = text.partition("-")
    start, end = int(start), int(end or start)
    return (start, end) if 0 < start <= end <= 65535 else None


def ranges(source, targets):
    rows = []
    for target, mapping in targets.items():
        if not target.startswith("tvdb_show:"):
            continue
        descriptor = re.fullmatch(r"tvdb_show:([0-9]+):s([0-9]+)", target)
        if descriptor is None or not mapping:
            return []
        series, season = map(int, descriptor.groups())
        if not (0 < series <= 2**32 - 1 and 0 <= season <= 65535):
            return []
        for source_range, target_range in mapping.items():
            left, right = interval(source_range), interval(target_range)
            # An unsupported range could overlap a usable one for the same entry.
            if left is None or right is None or left[1] - left[0] != right[1] - right[0]:
                return []
            rows.append((source, left[0], left[1], series, season, right[0]))
    return rows


def correct_aired_order(rows):
    # The 2026-11-22 snapshot uses the full-release order for Cowboy Bebop.
    # Compare episode links between TheTVDB's official and DVD season pages.
    series = 76885
    if (1, 1, 26, series, 1, 1) in rows:
        rows.remove((1, 1, 26, series, 1, 1))
        rows.update(
            (1, first, last, series, 1, aired)
            for first, last, aired in [
                (1, 1, 13), (2, 3, 1), (4, 6, 14), (7, 15, 3),
                (16, 17, 17), (18, 18, 12), (19, 26, 19),
            ]
        )
        return True
    return False


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("snapshot", type=Path, help="AniBridge v3 mappings.min.json")
    parser.add_argument("--output", type=Path, default=DEFAULT_OUTPUT)
    args = parser.parse_args()
    with args.snapshot.open("rb") as source:
        raw = source.read(20_000_001)
    if len(raw) > 20_000_000:
        parser.error("mapping snapshot exceeds 20 MB")
    data = json.loads(raw)
    meta = data["$meta"]
    if not re.fullmatch(r"3\.[0-9]+\.[0-9]+", meta["schema_version"]):
        parser.error("expected an AniBridge v3 release")
    rows = set()
    for key, targets in data.items():
        if re.fullmatch(r"anilist:[0-9]+", key):
            anilist = int(key.removeprefix("anilist:"))
            if 0 < anilist <= 2**32 - 1:
                rows.update(ranges(anilist, targets))
    if not rows:
        parser.error("no supported AniList to TVDB mappings")
    amended = correct_aired_order(rows)
    with args.output.open("w", encoding="utf-8", newline="\n") as output:
        output.write(f"# AniBridge v{meta['schema_version']} generated {meta['generated_on']}\n")
        output.write(f"# Upstream SHA-256 {hashlib.sha256(raw).hexdigest()}\n")
        if amended:
            output.write("# Cowboy Bebop order verified against https://thetvdb.com/series/cowboy-bebop/seasons/official/1\n")
            output.write("# AniList-relative numbers follow https://thetvdb.com/series/cowboy-bebop/seasons/dvd/1\n")
        output.write("# AniList ID\tfirst\tlast\tTheTVDB series ID\taired season\tfirst aired episode\n")
        for row in sorted(rows):
            output.write("\t".join(map(str, row)) + "\n")
    print(f"{len(rows)} ranges across {len({row[0] for row in rows})} AniList entries")


if __name__ == "__main__":
    main()

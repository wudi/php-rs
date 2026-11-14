#!/usr/bin/env python3
"""Generate ICU 79.1 BCP 47 mappings from its source tree."""

import argparse
import re
from pathlib import Path


def resource_rows(path):
    stack = []
    for raw in path.read_text(encoding="utf-8-sig").splitlines():
        line = raw.strip()
        if line == "}":
            stack.pop()
        elif match := re.fullmatch(r'("[^"]+"|[\w-]+)\{"([^"]*)"\}', line):
            key, value = match.groups()
            yield (*stack, key.strip('"'), value)
        elif match := re.fullmatch(r'([\w]+)(?::table\(nofallback\))?\{', line):
            stack.append(match[1])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("icu_source", type=Path, help="ICU checkout's icu4c/source directory")
    source = parser.parse_args().icu_source
    tags = (source / "common/uloc_tag.cpp").read_text()
    print("# ICU 79.1 BCP 47 aliases, keyword names and keyword values")
    print("# https://github.com/unicode-org/icu/blob/release-79.1/LICENSE")
    for table in ("LEGACY", "REDUNDANT"):
        body = tags.split(f"const char* {table}[] = {{", 1)[1].split("};", 1)[0]
        for old, new in re.findall(r'^\s*"([\w-]+)",\s*"([\w-]+)",', body, re.M):
            print(f"tag\t{old}\t{new}")
    for table, category in (("DEPRECATEDLANGS", "language"), ("DEPRECATEDREGIONS", "region")):
        body = tags.split(f"{table}[][", 1)[1].split("};", 1)[0]
        for old, new in re.findall(r'^\s*"([\w-]+)",\s*"([\w-]+)",', body, re.M):
            print(f"{category}\t{old}\t{new}")
    rows = list(resource_rows(source / "data/misc/keyTypeData.txt"))
    keys = {key: value or key for _, kind, key, value in
            (row for row in rows if len(row) == 4 and row[1] == "keyMap")}
    for key, value in sorted(keys.items()):
        if value != key:
            print(f"key\t{value}\t{key}")
    values = {}
    reverse = {}
    aliases = []
    legacy_aliases = []
    for row in rows + list(resource_rows(source / "data/misc/timezoneTypes.txt")):
        if len(row) != 5:
            continue
        _, kind, key, name, value = row
        if kind == "typeMap":
            legacy = name.replace(":", "/") if key == "timezone" else name
            values[key, value or name] = legacy
            if name not in {"CODEPOINTS", "REORDER_CODE", "RG_KEY_VALUE"}:
                reverse[key, legacy.lower()] = value or name
        elif kind == "bcpTypeAlias":
            aliases.append((key, name, value))
        elif kind == "typeAlias":
            legacy = value.replace(":", "/") if key == "timezone" else value
            values[key, name.lower()] = legacy
            alias = name.replace(":", "/") if key == "timezone" else name
            legacy_aliases.append((key, alias.lower(), legacy.lower()))
    for key, alias, canonical in aliases:
        legacy = next(k for k, short in keys.items() if short == key)
        values[legacy, alias] = values[legacy, canonical]
    for (key, value), legacy in sorted(values.items()):
        if value != legacy:
            print(f"type\t{key}\t{value}\t{legacy}")

    for key, alias, canonical in legacy_aliases:
        if (key, canonical) in reverse:
            reverse[key, alias] = reverse[key, canonical]
    for key, alias, canonical in aliases:
        legacy = next(k for k, short in keys.items() if short == key)
        reverse[legacy, alias] = canonical
    for (key, value), bcp in sorted(reverse.items()):
        if value != bcp:
            print(f"reverse\t{key}\t{value}\t{bcp}")


if __name__ == "__main__":
    main()

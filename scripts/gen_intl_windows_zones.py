#!/usr/bin/env python3
"""Generate Windows-to-IANA lookup data from ICU 79.1 windowsZones.txt."""

import argparse
import re
from pathlib import Path


def generate(source):
    data = source.read_text(encoding="utf-8-sig")
    print("# Generated from ICU 79.1 windowsZones.txt")
    print("# https://github.com/unicode-org/icu/blob/release-79.1/LICENSE")
    for name, regions in re.findall(r'^        "([^"]+)"\{\n(.*?)^        \}', data, re.M | re.S):
        mappings = re.findall(r'(\w+)\s*\{\s*((?:"[^"]*"\s*)+)\}', regions)
        assert any(region == "001" for region, _ in mappings), name
        for region, parts in mappings:
            zone = "".join(re.findall(r'"([^"]*)"', parts)).split()[0]
            print(name, region, zone, sep="\t")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    generate(parser.parse_args().source)

#!/usr/bin/env python3
"""Alternating SPL storage benchmark for php-rs and PHP reference binaries."""
import argparse
import json
import os
import statistics
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = Path(__file__).resolve().with_suffix('.php')
DEFAULT_RS = ROOT / 'target/release/php-rs'
DEFAULT_REF = ROOT / 'target/php-reference-8.5.14-dev/sapi/cli/php'
FIELDS = ('attach_ns', 'offset_exists_ns', 'remove_all_except_ns')


def invoke(binary, size):
    result = subprocess.run([str(binary), '-n', str(SCRIPT), str(size)],
                            check=True, capture_output=True, text=True)
    value = json.loads(result.stdout)
    expected = {'n': size, 'all_hits': size, 'kept': size // 2,
                'checksum': size * 3 + size // 2}
    for key, wanted in expected.items():
        if value.get(key) != wanted:
            raise RuntimeError(f'{binary} {key} mismatch: {value}')
    if set(value) != set(expected) | set(FIELDS):
        raise RuntimeError(f'{binary} returned unexpected result keys: {value}')
    if any(not isinstance(value[field], int) or value[field] < 0 for field in FIELDS):
        raise RuntimeError(f'{binary} returned invalid timings: {value}')
    return value


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--baseline', type=Path, metavar='OLD', help='saved php-rs executable')
    parser.add_argument('--sizes', default='128,1024,4096')
    parser.add_argument('-r', '--reps', type=int, default=5)
    args = parser.parse_args()
    sizes = tuple(int(item) for item in args.sizes.split(','))
    if not sizes or any(size <= 0 or size % 2 for size in sizes) or args.reps < 1:
        parser.error('sizes must be positive even integers and reps positive')
    binaries = [('php-rs', Path(os.environ.get('PHP_RS', DEFAULT_RS)))]
    if args.baseline:
        binaries.append(('baseline', args.baseline))
    binaries.append(('reference', Path(os.environ.get('REF_PHP', DEFAULT_REF))))
    binaries = [(name, path.resolve(strict=True)) for name, path in binaries]
    samples = {}
    for size in sizes:
        for repetition in range(args.reps):
            order = binaries if repetition % 2 == 0 else tuple(reversed(binaries))
            for name, binary in order:
                invoke(binary, size)  # discard one warm-up per size and binary
                value = invoke(binary, size)
                for field in FIELDS:
                    samples.setdefault((name, size, field), []).append(value[field] / size)
    print('ns/element medians (checksum and storage values verified)')
    for size in sizes:
        print(f'size={size} objects (timings in ns/element)')
        for name, _ in binaries:
            medians = [statistics.median(samples[name, size, field]) for field in FIELDS]
            rendered = ' '.join(f'{field.removesuffix("_ns")}={median:.1f}'
                               for field, median in zip(FIELDS, medians))
            print(f'  {name:9s} {rendered}')


if __name__ == '__main__':
    main()

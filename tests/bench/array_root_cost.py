#!/usr/bin/env python3
"""Measure array memory use and write costs before and after root scans."""

import argparse
import hashlib
import json
import os
import statistics
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = Path(__file__).with_suffix('.php')
PHP_RS = Path(os.environ.get('PHP_RS', ROOT / 'target/release/php-rs'))
REF_PHP = Path(os.environ.get('REF_PHP', ROOT / 'target/php-reference-8.5.14-dev/sapi/cli/php'))
CASES = ('unscanned', 'scanned-no-refs', 'ref-insert-delete')


def run(executable, suite, case, size, rounds):
    command = [str(executable), '-n', str(SCRIPT), suite, case, str(size), str(rounds)]
    result = subprocess.run(command, check=True, capture_output=True, text=True)
    if result.stderr:
        raise ValueError(f'{executable}: unexpected stderr: {result.stderr}')
    return json.loads(result.stdout)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--suite', choices=('memory', 'write', 'both'), default='both',
                        help='Run long write tests without retaining a proportional number of arrays')
    parser.add_argument('--sizes', default='64,256,1024')
    parser.add_argument('-r', '--reps', type=int, default=5)
    parser.add_argument('--rounds', type=int, default=10000)
    parser.add_argument('--baseline', type=Path, help='older php-rs executable')
    parser.add_argument('--trials', type=Path, metavar='PATH', help='save raw samples and SHA-256')
    args = parser.parse_args()
    if args.reps < 1 or args.rounds < 1:
        parser.error('--reps and --rounds must be positive')
    try:
        sizes = [int(size_text.strip()) for size_text in args.sizes.split(',')]
    except ValueError as error:
        parser.error(f'--sizes must be a comma-separated list of integers: {error}')
    if not sizes or any(size < 1 for size in sizes):
        parser.error('--sizes must contain only positive integers')
    binaries = []
    if args.baseline:
        binaries.append(('baseline', args.baseline.resolve()))
    binaries += [('php-rs', PHP_RS.resolve()), ('reference', REF_PHP.resolve())]
    binary_sha = {name: hashlib.sha256(path.read_bytes()).hexdigest() for name, path in binaries}
    if args.trials:
        args.trials.parent.mkdir(parents=True, exist_ok=True)
        trial_file = args.trials.open('w', encoding='utf-8')
    else:
        trial_file = None
    try:
        for size in sizes:
            for suite in (('memory', 'write') if args.suite == 'both' else (args.suite,)):
                for case in CASES:
                    samples = {name: [] for name, _ in binaries}
                    expected = None
                    for trial in range(args.reps + 1):
                        offset = trial % len(binaries)
                        for name, executable in binaries[offset:] + binaries[:offset]:
                            effective_rounds = (args.rounds if suite == 'write'
                                                else max(1, args.rounds // 10))
                            data = run(executable, suite, case, size, effective_rounds)
                            if data.get('rounds') != effective_rounds:
                                raise SystemExit(
                                    f"rounds mismatch: {suite}/{case}/{size} {name} "
                                    f"expected {effective_rounds}, got {data.get('rounds')}"
                                )
                            key = (data['checksum'], data['state'])
                            if expected is None:
                                expected = key
                            if key != expected:
                                raise SystemExit(f'checksum/state mismatch: {suite}/{case}/{size} {name}')
                            if trial:
                                if suite == 'memory':
                                    value = data['bytes_per_array']
                                elif case == 'ref-insert-delete':
                                    value = data['ns_per_pair']
                                else:
                                    value = data['ns'] / effective_rounds
                                samples[name].append(value)
                                if trial_file:
                                    sample = {
                                        'suite': suite,
                                        'case': case,
                                        'size': size,
                                        'trial': trial,
                                        'binary': name,
                                        'value': value,
                                        'rounds': data['rounds'],
                                        'checksum': data['checksum'],
                                        'state': data['state'],
                                        'sha256': binary_sha[name],
                                    }
                                    if suite == 'memory':
                                        sample.update({
                                            'raw_bytes': data['bytes'],
                                            'allocator_bytes': data['allocator_bytes'],
                                            'denominator': data['rounds'],
                                        })
                                    else:
                                        sample.update({
                                            'elapsed_ns': data['ns'],
                                            'denominator': data['rounds'],
                                        })
                                        if data['ns_per_pair'] is not None:
                                            sample['ns_per_pair'] = data['ns_per_pair']
                                    json.dump(sample, trial_file)
                                    trial_file.write('\n')
                    unit = 'bytes/array' if suite == 'memory' else ('ns/pair' if case == 'ref-insert-delete' else 'ns/operation')
                    values = ''.join(f' {name}_{unit}={statistics.median(samples[name]):.2f}'
                                     for name, _ in binaries)
                    print(f'{suite}/{case} size={size} rounds={effective_rounds} '
                          f'checksum={expected[0]}{values}')
    finally:
        if trial_file:
            trial_file.close()
    print('reference_sha256=' + hashlib.sha256(REF_PHP.read_bytes()).hexdigest())


if __name__ == '__main__':
    main()

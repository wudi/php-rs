<?php
error_reporting(E_ALL & ~E_DEPRECATED);
$n = (int)($argv[1] ?? 128);
if ($n < 1 || ($n & 1) !== 0) throw new InvalidArgumentException('size must be positive and even');
$objects = [];
$keep = new SplObjectStorage();
for ($i = 0; $i < $n; ++$i) {
    $object = new stdClass();
    $objects[] = $object;
    if (($i & 1) === 0) $keep[$object] = null;
}
$storage = new SplObjectStorage();
$start = hrtime(true);
foreach ($objects as $i => $object) $storage->attach($object, $i);
$attach_ns = hrtime(true) - $start;
$offset_hits = 0;
$start = hrtime(true);
foreach ($objects as $object) if ($storage->offsetExists($object)) ++$offset_hits;
$offset_exists_ns = hrtime(true) - $start;
if ($offset_hits !== $n) throw new LogicException("offsetExists mismatch: {$offset_hits} != {$n}");
foreach ($objects as $i => $object) {
    if (!$storage->offsetExists($object) || $storage[$object] !== $i) {
        throw new LogicException("stored key/value mismatch at {$i}");
    }
}
$start = hrtime(true);
$storage->removeAllExcept($keep);
$remove_all_except_ns = hrtime(true) - $start;
$kept = count($storage);
if ($kept !== intdiv($n, 2)) throw new LogicException("removeAllExcept kept {$kept}");
foreach ($objects as $i => $object) {
    $exists = $storage->offsetExists($object);
    $should_exist = ($i & 1) === 0;
    if ($exists !== $should_exist || ($exists && $storage[$object] !== $i)) {
        throw new LogicException("filtered key/value mismatch at {$i}");
    }
}
$checksum = $kept + $offset_hits + count($objects) + $n;
$expected = intdiv($n, 2) + $n + $n + $n;
if ($checksum !== $expected) throw new LogicException("checksum mismatch: {$checksum} != {$expected}");
echo json_encode(['n' => $n, 'all_hits' => $offset_hits, 'kept' => $kept,
    'checksum' => $checksum, 'attach_ns' => $attach_ns,
    'offset_exists_ns' => $offset_exists_ns,
    'remove_all_except_ns' => $remove_all_except_ns], JSON_THROW_ON_ERROR), "\n";

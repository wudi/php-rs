# Use Ds collections with php-rs

The built-in Ds extension targets PECL `ds` 2.0.0. It provides `Ds\Seq`,
`Ds\Map`, `Ds\Set`, `Ds\Heap`, `Ds\Pair`, and the `Ds\Key` interface, plus the
`Ds\seq()`, `Ds\map()`, `Ds\set()`, and `Ds\heap()` constructors.

Collections keep their elements in native Rust storage. `Ds\Seq` uses a
power-of-two ring buffer, so `push`, `pop`, `shift` and `unshift` are amortized
O(1). `Ds\Map` and `Ds\Set` use an insertion-ordered bucket list with tombstones
and a power-of-two lookup table with collision chains. Map and Set keys use
identity comparison, except that objects implementing `Ds\Key` compare through
`hash()` and `equals()`. Sequence, map, and set capacity starts at 8 and grows
to the next power of two. `allocate()` refuses sizes that exceed `memory_limit`
or cannot be reserved.

Dimension access and `foreach` go through generic `ObjectHandlers` callbacks.
`foreach` walks a snapshot taken when iteration starts, so later mutations of
the original collection do not change the values the loop sees. Heap iteration
pops a clone, so the original heap is unchanged.

## Enable the extension

Build `php-cli` with the `ext-ds` Cargo feature:

```sh
cargo build --release --locked -p php-cli --features ext-ds
export PATH="$PWD/target/release:$PATH"
php-rs -n --ri ds
```

## Collections

```php
<?php
$seq = new Ds\Seq([3, 1, 2]);
$seq->sort();
echo $seq->join(","), PHP_EOL;

$map = Ds\map(["a" => 1, "b" => 2]);
$map["c"] = 3;
foreach ($map as $key => $value) {
    echo "$key=$value\n";
}

$set = new Ds\Set([1, "1", 1]);
var_dump($set->toArray());

$heap = new Ds\Heap([3, 1, 2]);
while (!$heap->isEmpty()) {
    echo $heap->pop(), PHP_EOL;
}
```

`Ds\Seq`, `Ds\Map`, and `Ds\Set` implement `ArrayAccess`, `Countable`,
`IteratorAggregate`, and `JsonSerializable`. `Ds\Heap` omits `ArrayAccess`.

## Known differences

- Sorting uses the engine's stable sort. The sort does not panic when a user
  comparator is inconsistent.
- Hash mixing is internal. Collision order is not observable except through
  insertion order, which is preserved.
- Object handles in `var_dump` output follow php-rs allocation order.
- Upstream PHPT coverage lives in `https://github.com/php-ds/ext-ds` at
  `v2.0.0`. Run it with `scripts/phpt.py` against its `tests` directory.

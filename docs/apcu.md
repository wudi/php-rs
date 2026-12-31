# Use APCu with php-rs

The built-in APCu extension targets PECL APCu 5.2.0. It provides the user
cache functions (`apcu_store()`, `apcu_fetch()`, `apcu_add()`, `apcu_delete()`,
`apcu_inc()`, `apcu_dec()`, `apcu_cas()`, `apcu_entry()`, and the info helpers),
`APCUIterator`, the `APC_*` constants, and the `apc.*` INI settings.

The cache is process-wide. `php-rs serve` and FPM workers share one store
across threads and requests. Cache allocations stay outside request heap
accounting.

## Enable the extension

Build `php-cli` with the `ext-apcu` Cargo feature:

```sh
cargo build --release --locked -p php-cli --features ext-apcu
export PATH="$PWD/target/release:$PATH"
php-rs -n --ri apcu
```

CLI leaves the cache disabled unless `apc.enable_cli=1`, matching upstream:

```sh
php-rs -n -d apc.enable_cli=1 -r 'var_dump(apcu_store("k", "v"), apcu_fetch("k"));'
```

`serve` and FPM honor `apc.enabled` (default on) and do not require
`apc.enable_cli`.

## Store and fetch values

```php
<?php
apcu_store('greeting', 'hello', 60);
var_dump(apcu_fetch('greeting'));

apcu_store([
    'user:1' => ['name' => 'Ada'],
    'user:2' => ['name' => 'Grace'],
]);
var_dump(apcu_fetch(['user:1', 'user:2']));

$hits = apcu_inc('hits');
var_dump($hits, apcu_cas('hits', $hits, 0));

$page = apcu_entry('page:home', function ($key) {
    return ['key' => $key, 'built' => time()];
}, 30);
```

Scalars stay in native form. Arrays of scalars and nested arrays are stored
without serialization. With `apc.serializer=php`, arrays that contain objects
or references are kept as a serialized `Send + Sync` payload. With
`apc.serializer=default`, those arrays are stored as a native graph that
preserves references and cycles. Objects are always serialized.

When the [compression extensions](compression.md) are built in, `apc.serializer`
can be `zstd`, `lz4` or `brotli` to compress every stored array and object.

## Iterate and inspect the cache

```php
<?php
foreach (new APCUIterator('/^user:/') as $key => $row) {
    echo $key, ' => ', $row['value']['name'], PHP_EOL;
}

var_dump(apcu_cache_info(true));
var_dump(apcu_sma_info(true));
var_dump(apcu_key_info('greeting'));
```

## Configuration

| Setting | Default | Access |
|---|---|---|
| `apc.enabled` | `1` | SYSTEM |
| `apc.enable_cli` | `0` | SYSTEM |
| `apc.shm_size` | `32M` | SYSTEM |
| `apc.entries_hint` | `0` | SYSTEM |
| `apc.ttl` | `0` | SYSTEM |
| `apc.gc_ttl` | `3600` | SYSTEM |
| `apc.slam_defense` | `0` | SYSTEM |
| `apc.serializer` | `php` | SYSTEM |
| `apc.preload_path` | empty | SYSTEM |
| `apc.use_request_time` | `0` | ALL |

`apc.shm_size` is the process store byte limit. When the limit is reached the
store drops expired entries, then least-recently-used entries, and clears the
cache if free space stays below `apc.expunge_threshold`.

## Tests

The `apcu` module in `crates/php-cli/tests/compat/` covers the disabled CLI
default and, with `apc.enable_cli=1`, enabled store/fetch, counters,
iterators, references, and error paths. Run it with
`cargo test --locked -p php-cli --features ext-apcu --test compat -- apcu::`.
The Rust test
`crates/php-engine/tests/ext_apcu.rs` also checks request sharing and
concurrent worker threads. To compare enabled CLI behavior with the reference
build:

```sh
php-rs -n -d apc.enable_cli=1 script.php
php -n -d apc.enable_cli=1 script.php
```

## Known differences

- The store is an in-process sharded map, not SysV/mmap shared memory. SMA
  block lists, slot distribution, and exact `mem_size` values therefore differ
  from PECL APCu. The reported fields and success/failure behavior match.
- `apcu_cache_info()` and `APCUIterator` walk shard order, so unsorted entry
  order can differ. Tests that care about order should sort keys.
- Arrays that contain references or cycles are stored as a native graph so
  fetch can restore them without re-entering `unserialize()`. Objects still
  use the PHP serializer. Unregistered serializers such as `igbinary` fall
  back to the default behavior.
- `apc.mmap_file_mask`, `apc.mmap_hugepage_size`, and `apc.coredump_unmap` are
  accepted for compatibility and do not change the allocator.
- Preload reads `*.data` files with the PHP unserializer. ZTS builds of
  upstream APCu skip preload; php-rs still loads the files when the path is
  set.
- `APCUIterator` reads the live cache when iteration starts, so entries stored
  after construction are visible. Concurrent deletes during iteration may
  still differ from upstream slot walking.
- After `pcntl_fork()`, each process keeps its own copy of the in-process
  store. Slam defense still uses the process id, so `ghbug335` matches.

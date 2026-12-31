#![cfg(feature = "ext-ds")]

use php_engine::builtins::extensions::shared_registry;
use php_engine::{RequestGuard, Vm};

fn run_php(code: &str) -> String {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", shared_registry()).unwrap();
    vm.capture_output();
    let src = code.trim_start().strip_prefix("<?php").unwrap_or(code);
    let status = vm.run_direct(src);
    let out = String::from_utf8_lossy(&vm.take_output()).into_owned();
    assert_eq!(status, 0, "PHP failed with status {status}:\n{out}");
    out
}

#[test]
fn ds_seq_map_set_heap_pair() {
    let out = run_php(
        r#"<?php
        var_dump(extension_loaded('ds'));
        $seq = new Ds\Seq([1, 2, 3]);
        var_dump($seq->toArray());
        $map = new Ds\Map(['a' => 1]);
        var_dump($map->get('a'), $map->keys()->toArray());
        $set = new Ds\Set([1, '1', 1]);
        var_dump($set->toArray());
        $heap = new Ds\Heap([3, 1, 2]);
        var_dump($heap->toArray());
        $pair = new Ds\Pair('k', 'v');
        var_dump($pair->key, $pair->value);
        var_dump(Ds\seq([9])->toArray());
        "#,
    );
    assert!(out.contains("bool(true)"), "{out}");
    assert!(out.contains("int(1)"), "{out}");
    assert!(out.contains("string(1) \"a\""), "{out}");
    assert!(out.contains("string(1) \"k\""), "{out}");
}

#[test]
fn ds_ring_shift_and_table_remove() {
    let out = run_php(
        r#"<?php
        $seq = new Ds\Seq();
        for ($i = 0; $i < 20; $i++) { $seq->push($i); }
        for ($i = 0; $i < 10; $i++) { $seq->shift(); }
        $seq->unshift(-1);
        var_dump($seq->toArray());
        $map = new Ds\Map();
        for ($i = 0; $i < 12; $i++) { $map[$i] = $i; }
        $map->remove(3);
        $map->remove(7);
        var_dump($map->count(), $map->hasKey(3), $map->get(8));
        "#,
    );
    assert!(out.contains("int(-1)"), "{out}");
    assert!(out.contains("int(10)"), "{out}");
    assert!(out.contains("bool(false)"), "{out}");
    assert!(out.contains("int(8)"), "{out}");
}

#[test]
fn ds_foreach_snapshot_and_heap_order() {
    let out = run_php(
        r#"<?php
        $seq = new Ds\Seq([1, 2, 3]);
        $seen = [];
        foreach ($seq as $v) {
            $seen[] = $v;
            if ($v === 1) { $seq->push(9); }
        }
        var_dump($seen, $seq->toArray());
        $heap = new Ds\Heap([3, 1, 2]);
        $order = [];
        foreach ($heap as $v) { $order[] = $v; }
        var_dump($order, $heap->count());
        "#,
    );
    assert!(out.contains("array(3)"), "{out}");
    assert!(out.contains("int(9)"), "{out}");
    assert!(out.contains("int(3)"), "{out}");
}

#[test]
fn ds_reentrancy_and_errors() {
    let out = run_php(
        r#"<?php
        class Boom {
            public function __destruct() { echo "dtor\n"; }
        }
        $seq = new Ds\Seq([new Boom()]);
        $seq->clear();
        echo "cleared\n";
        try { (new Ds\Seq)->pop(); } catch (Throwable $e) { echo get_class($e), "\n"; }
        try { (new Ds\Map)->get("x"); } catch (Throwable $e) { echo get_class($e), "\n"; }
        $seq = new Ds\Seq([2, 1]);
        $seq->sort(function ($a, $b) { return 1; });
        var_dump($seq->count());
        "#,
    );
    assert!(out.contains("dtor"), "{out}");
    assert!(out.contains("cleared"), "{out}");
    assert!(out.contains("UnderflowException"), "{out}");
    assert!(out.contains("OutOfBoundsException"), "{out}");
    assert!(out.contains("int(2)"), "{out}");
}

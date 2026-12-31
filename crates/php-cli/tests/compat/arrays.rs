#[test]
fn packed_fill_heap() {
    super::Case::new(
        "arrays/packed_fill_heap.php",
        r#"<?php

$previousLimit = ini_set('memory_limit', '2M');
var_dump(count(array_fill(0, 900, null)));
ini_set('memory_limit', $previousLimit);

$baseline = memory_get_usage(true);
$values = array_fill(50, 131022, 'original');
$filled = memory_get_usage(true) - $baseline;
var_dump($filled, count($values), array_key_first($values), array_key_last($values));

$copy = $values;
$copy[50] = 'changed';
var_dump(memory_get_usage(true) - $baseline, $values[50], $copy[50]);
unset($copy);
var_dump(memory_get_usage(true) - $baseline === $filled);

$values[] = 'appended';
var_dump(memory_get_usage(true) - $baseline, array_key_last($values), $values[131072]);
unset($values);
var_dump(memory_get_usage(true) === $baseline);
"#,
    )
    .check(
        r#"int(900)
int(2113536)
int(131022)
int(50)
int(131071)
int(4227072)
string(8) "original"
string(7) "changed"
bool(true)
int(4210688)
int(131072)
string(8) "appended"
bool(true)
"#
        .as_bytes(),
        0,
    );
}

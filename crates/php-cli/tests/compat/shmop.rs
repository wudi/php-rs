#[test]
fn basic() {
    super::Case::new(
        "shmop/basic.php",
        r#"<?php
// requires: shmop
$key = 0x82000000 | getmypid();
$shm = shmop_open($key, "n", 0600, 128);
if ($shm === false) {
    echo "open failed\n";
    return;
}
echo "size=", shmop_size($shm), "\n";
$n = shmop_write($shm, "hello", 0);
echo "wrote=", $n, "\n";
echo "read=", shmop_read($shm, 0, $n), "\n";
$ro = shmop_open($key, "a", 0600, 128);
try {
    shmop_write($ro, "x", 0);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
echo "del=", shmop_delete($shm) ? "ok" : "fail", "\n";
try {
    new Shmop();
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
"#,
    )
    .check(
        r#"size=128
wrote=5
read=hello
Read-only segment cannot be written
del=ok
Cannot directly construct Shmop, use shmop_open() instead
"#
        .as_bytes(),
        0,
    );
}

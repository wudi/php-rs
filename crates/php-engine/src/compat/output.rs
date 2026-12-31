#[test]
fn buffering() {
    super::assert_php(
        r#"<?php
echo "before ";
ob_start();
echo "buffered";
$x = ob_get_contents();
ob_end_clean();
echo "|$x| level=", ob_get_level(), "\n";
ob_start();
echo "chunk1";
ob_start();
echo " chunk2";
$inner = ob_get_clean();
$outer = ob_get_clean();
echo "$outer+$inner\n";
echo "print: ";
print("p");
echo "\n";
"#,
        b"before |buffered| level=0\nchunk1+ chunk2\nprint: p\n",
        0,
    );
}

#[test]
fn error_handling() {
    super::assert_php(
        r#"<?php
$reported = error_reporting(E_ALL);
error_reporting(E_ALL & ~E_NOTICE);
echo error_reporting(), "\n";
$old = set_error_handler(function ($no, $str) {
    echo "handler: [$no] $str\n";
    return true;
});
trigger_error("custom warning", E_USER_WARNING);
trigger_error("custom notice", E_USER_NOTICE);
restore_error_handler();
trigger_error("after restore", E_USER_WARNING);
"#,
        r#"30711
handler: [512] custom warning
handler: [1024] custom notice

Warning: after restore in /case.php on line 12
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn get_error_handler() {
    super::assert_php(
        r#"<?php
function h1() {}
function h2() {}

var_dump(get_error_handler());
set_error_handler('h1');
var_dump(get_error_handler());
set_error_handler('h2');
var_dump(get_error_handler());
restore_error_handler();
var_dump(get_error_handler());
restore_error_handler();
var_dump(get_error_handler());

var_dump(get_exception_handler());
set_exception_handler('h1');
var_dump(get_exception_handler());
set_exception_handler('h2');
var_dump(get_exception_handler());
restore_exception_handler();
var_dump(get_exception_handler());
restore_exception_handler();
var_dump(get_exception_handler());
"#,
        r#"NULL
string(2) "h1"
string(2) "h2"
string(2) "h1"
NULL
NULL
string(2) "h1"
string(2) "h2"
string(2) "h1"
NULL
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn ob_get_status_growth() {
    super::assert_php(
        r#"<?php
// `handler->buffer.size` is the real capacity, grown in whole
// PHP_OUTPUT_HANDLER_INITBUF_SIZE steps (main/output.c:887), not the initial
// chunk size.
ob_start();
$seen = [];
$last = 0;
for ($i = 1; $i <= 200; $i++) {
    echo str_repeat("x", 924);
    $s = ob_get_status()['buffer_size'];
    if ($s !== $last) {
        $seen[$i] = $s;
        $last = $s;
    }
}
$used = ob_get_status()['buffer_used'];
ob_end_clean();
var_dump($seen, $used);
"#,
        r#"array(12) {
  [1]=>
  int(16384)
  [18]=>
  int(32768)
  [36]=>
  int(49152)
  [54]=>
  int(65536)
  [71]=>
  int(81920)
  [89]=>
  int(98304)
  [107]=>
  int(114688)
  [125]=>
  int(131072)
  [142]=>
  int(147456)
  [160]=>
  int(163840)
  [178]=>
  int(180224)
  [196]=>
  int(196608)
}
int(184800)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn ob_handler_destruct() {
    super::assert_php(
        r#"<?php
// freeing the running handler's callback drops its last reference, so the
// destructor runs before the lock-error fatal (gh20352)
class Handler {
    public function __destruct() {
        echo "[destruct]\n";
        for ($i = 0; $i < 2; $i++) {
            var_dump(ob_start(static function () {}));
        }
    }
    public function __invoke($x) {
        ob_start('foo');
        return $x;
    }
}
ob_start(new Handler, 1);
echo "trigger";
"#,
        r#"[destruct]

Notice: ob_start(): Failed to create buffer in /case.php on line 8
bool(false)

Notice: ob_start(): Failed to create buffer in /case.php on line 8
bool(false)

Fatal error: ob_start(): Cannot use output buffering in output buffering display handlers in /case.php on line 12
Stack trace:
#0 /case.php(12): ob_start('foo')
#1 /case.php(17): Handler->__invoke('trigger', 1)
#2 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn ob_locked() {
    super::assert_php(
        r#"<?php
// using output buffering from inside a display handler is fatal (ob_011)
function obh($s) { return ob_get_flush(); }
ob_start('obh');
echo "boom\n";
"#,
        r#"
Fatal error: ob_get_flush(): Cannot use output buffering in output buffering display handlers in /case.php on line 3
Stack trace:
#0 /case.php(3): ob_get_flush()
#1 [internal function]: obh('boom\n', 9)
#2 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn ob_locked_and_unerasable() {
    super::assert_php(
        r#"<?php
// ob operations inside a display handler are fatal (ob_011) and an unerasable
// buffer refuses every clean/flush/pop with a notice (main/output.c)
function cb($s) { return "[$s]"; }

ob_start('cb', 0, false);
echo "kept";
var_dump(ob_clean());
var_dump(ob_flush());
var_dump(ob_end_flush());
var_dump(ob_get_level());
ob_end_flush();
echo "\n";

function print_flush_handler($s) { return strtoupper($s); }

ob_start('print_flush_handler');
echo "data";
ob_end_flush();
echo "\n";

function obh($s) { return ob_get_flush(); }
ob_start('obh');
echo "boom\n";
"#,
        r#"
Fatal error: ob_get_flush(): Cannot use output buffering in output buffering display handlers in /case.php on line 22
Stack trace:
#0 /case.php(22): ob_get_flush()
#1 [internal function]: obh('boom\n', 9)
#2 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn ob_unerasable() {
    super::assert_php(
        r#"<?php
// an unerasable/unflushable/uncleanable buffer refuses the operation with a
// notice naming the handler and its level (main/output.c:php_output_stack_pop)
function cb($s) { return "[$s]"; }

ob_start('cb', 0, false);
echo "kept";
var_dump(ob_clean());
var_dump(ob_flush());
var_dump(ob_end_flush());
var_dump(ob_end_clean());
var_dump(ob_get_level());
$s = ob_get_clean();
var_dump($s);
echo "end\n";
"#,
        r#"[kept
Notice: ob_clean(): Failed to delete buffer of cb (0) in /case.php on line 8
bool(false)

Notice: ob_flush(): Failed to flush buffer of cb (0) in /case.php on line 9
bool(false)

Notice: ob_end_flush(): Failed to send buffer of cb (0) in /case.php on line 10
bool(false)

Notice: ob_end_clean(): Failed to discard buffer of cb (0) in /case.php on line 11
bool(false)
int(1)

Notice: ob_get_clean(): Failed to discard buffer of cb (0) in /case.php on line 13

Notice: ob_get_clean(): Failed to delete buffer of cb (0) in /case.php on line 13
string(379) "kept
Notice: ob_clean(): Failed to delete buffer of cb (0) in /case.php on line 8
bool(false)

Notice: ob_flush(): Failed to flush buffer of cb (0) in /case.php on line 9
bool(false)

Notice: ob_end_flush(): Failed to send buffer of cb (0) in /case.php on line 10
bool(false)

Notice: ob_end_clean(): Failed to discard buffer of cb (0) in /case.php on line 11
bool(false)
int(1)
"
end
]"#
        .as_bytes(),
        0,
    );
}

#[test]
fn owned_buffer_lifecycle() {
    super::assert_php(
        super::shared::OUTPUT_OWNED_BUFFER_LIFECYCLE,
        r#"int(112)
int(32768)
int(17000)
int(17000)
bool(true)
string(32) "b607d2c92b71ee2a4ba9f5946dfe6866"
int(112)
int(32768)
int(17000)
int(17000)
bool(true)
string(32) "b607d2c92b71ee2a4ba9f5946dfe6866"
array(3) {
  [0]=>
  array(2) {
    [0]=>
    int(5000)
    [1]=>
    int(1)
  }
  [1]=>
  array(2) {
    [0]=>
    int(0)
    [1]=>
    int(2)
  }
  [2]=>
  array(2) {
    [0]=>
    int(4)
    [1]=>
    int(10)
  }
}
string(4) "tail"
int(5000)
string(32) "0f88065771357d27f44fa6972fca73e9"
"#
        .as_bytes(),
        0,
    );
}

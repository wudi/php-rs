#[test]
fn fused_scalar_interrupt() {
    super::Case::new("functions/fused_scalar_interrupt.php", r#"<?php
// requires: pcntl posix
// Re-enter a one-parameter callback with an extra argument while a call is live.
$events = [];
$cb = static function ($value) use (&$events) {
    $events[] = ['enter', func_get_args()];
    if ($value === 1) posix_kill(posix_getpid(), SIGUSR1);
    $events[] = ['leave', func_num_args(), func_get_arg(1)];
};
pcntl_async_signals(true);
pcntl_signal(SIGUSR1, function () use (&$events, $cb) {
    $events[] = 'signal';
    $cb(2, 12);
});
foreach ([0, 1, 3] as $value) $cb($value, 10 + $value);
echo json_encode($events, JSON_THROW_ON_ERROR), "\n";
"#)
        .check(b"[[\"enter\",[0,10]],[\"leave\",2,10],[\"enter\",[1,11]],\"signal\",[\"enter\",[2,12]],[\"leave\",2,12],[\"leave\",2,11],[\"enter\",[3,13]],[\"leave\",2,13]]\n", 0);
}

#[test]
fn inc_redeclare() {
    super::Case::new("functions/inc_redeclare.php", r#"<?php
// do_bind_function_error reports the file:line of the earlier declaration,
// even when it came from a different compilation unit
include __DIR__ . '/inc_redeclare/helper.inc';
include __DIR__ . '/inc_redeclare/helper.inc';
"#)
        .with_script()
        .fixture("functions/inc_redeclare/helper.inc", super::FUNCTIONS_INC_REDECLARE_HELPER_INC.as_bytes())
        .check(r#"
Fatal error: Cannot redeclare function gh16509_test() (previously declared in @ROOT@/tests/cases/functions/inc_redeclare/helper.inc:2) in @ROOT@/tests/cases/functions/inc_redeclare/helper.inc on line 2
Stack trace:
#0 {main}
"#.as_bytes(), 255);
}

#[test]
fn native_rust_signatures() {
    super::Case::new("functions/native_rust_signatures.php", r#"<?php
// requires: ctype

foreach (['ctype_alpha', 'ctype_digit', 'strlen', 'sort', 'array_multisort'] as $name) {
    $function = new ReflectionFunction($name);
    echo json_encode([
        $function->getName(),
        $function->getExtensionName(),
        $function->getNumberOfRequiredParameters(),
        (string) $function->getReturnType(),
        array_map(static function (ReflectionParameter $parameter): array {
            $hasDefault = $parameter->isDefaultValueAvailable();
            return [
                $parameter->getName(),
                (string) $parameter->getType(),
                $parameter->isPassedByReference(),
                $parameter->canBePassedByValue(),
                $parameter->isVariadic(),
                $hasDefault ? $parameter->getDefaultValue() : null,
                $hasDefault && $parameter->isDefaultValueConstant() ? $parameter->getDefaultValueConstantName() : null,
            ];
        }, $function->getParameters()),
    ]), "\n";
}

var_dump(ctype_alpha(text: 'abc'), ctype_digit(text: '123'), strlen(string: 'abc'));
$values = ['c', 'a', 'b'];
var_dump(sort(array: $values), $values);
var_dump(array_multisort([3, 1, 2], SORT_ASC));
var_dump(is_string(show_source(filename: __FILE__, return: true)));
var_dump(json_decode(json: '{"answer":42}', associative: true));

$method = new ReflectionMethod(JsonSerializable::class, 'jsonSerialize');
var_dump($method->isAbstract(), $method->hasReturnType(), (string) $method->getTentativeReturnType());
var_dump((new DateTimeZone('UTC'))->getName());
"#)
        .with_script()
        .check(r#"["ctype_alpha","ctype",1,"bool",[["text","mixed",false,true,false,null,null]]]
["ctype_digit","ctype",1,"bool",[["text","mixed",false,true,false,null,null]]]
["strlen","Core",1,"int",[["string","string",false,true,false,null,null]]]
["sort","standard",1,"true",[["array","array",true,false,false,null,null],["flags","int",false,true,false,0,"SORT_REGULAR"]]]
["array_multisort","standard",1,"true",[["array","",true,true,false,null,null],["rest","",true,true,true,null,null]]]
bool(true)
bool(true)
int(3)
bool(true)
array(3) {
  [0]=>
  string(1) "a"
  [1]=>
  string(1) "b"
  [2]=>
  string(1) "c"
}
bool(true)
bool(true)
array(1) {
  ["answer"]=>
  int(42)
}
bool(true)
bool(false)
string(5) "mixed"
string(3) "UTC"
"#.as_bytes(), 0);
}

#[test]
fn owned_attached_slots() {
    super::Case::new("functions/owned_attached_slots.php", super::shared::FUNCTIONS_OWNED_ATTACHED_SLOTS)
        .check(b"[[\"start:include\",\"argument\"],[\"start:include:eval\",\"new\"],\"start:include:eval\",\"argument:changed\",\"new\"]\n[[\"start:include\",\"again\"],[\"start:include:eval\",\"new\"],\"start:include:eval\",\"again:changed\",\"new\"]\n", 0);
}

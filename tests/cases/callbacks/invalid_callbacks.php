<?php
// zend_fcall_info_init diagnostics for non-callable arguments
class foo
{
    private function bar()
    {
    }
    protected function baz()
    {
    }
}
$f = new foo;

$cases = [
    'unknown class' => 'UndefC::test',
    'private method' => [$f, 'bar'],
    'protected method' => [$f, 'baz'],
    'missing method' => [$f, 'nope'],
    'unknown function' => 'undef_fn',
    'empty array' => [],
    'non-class first member' => [1, 'x'],
    'missing static method' => ['stdClass', 'nope'],
];
foreach ($cases as $label => $cb) {
    echo "$label: ";
    try {
        call_user_func($cb);
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}
try {
    call_user_func_array('undef_fn', []);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
try {
    array_map('undef_fn', [1]);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

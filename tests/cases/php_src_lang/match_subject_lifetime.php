<?php
// An arm can release the last owner of a CV before the rest of the arm runs.
class SubjectToken {
    function __destruct() { echo "destroy\n"; }
}
function body($value) { echo "body\n"; return $value; }
function lifetime() {
    $x = new SubjectToken;
    echo match ($x) { 1, 2 => 0, default => body($x = 3) }, "\n";
    echo match (new SubjectToken) { 1, 2 => 0, default => body(4) }, "\n";
}
lifetime();

set_error_handler(function ($level, $message, $file, $line) {
    echo $message, " at ", $line, "\n";
});
echo match ($missing) { 1 + 2, 4 + 5 => 'int', default => 'miss' }, "\n";
echo match ($missing) { 'a'.'b', 'c'.'d' => 'str', default => 'miss' }, "\n";
echo match ($missing) { true, false, null => 'live' }, "\n";
restore_error_handler();

foreach ([42, 'abc', false, null, new stdClass] as $x) {
    $alias =& $x;
    try {
        match ($x) { 1, 2 => 'hit' };
    } catch (UnhandledMatchError $e) {
        echo $e->getMessage(), "\n";
    }
    unset($alias);
}
function setSubject() { global $subject; $subject = 2; }
set_error_handler(function () { echo "warning\n"; setSubject(); });
unset($subject);
try {
    echo match ($subject) { 1, 2 => 'unexpected' };
} catch (UnhandledMatchError $e) {
    echo $e->getMessage(), "\n";
}
restore_error_handler();

function attached() {
    $code = 'try { match ($n) { 1, 2 => 3 }; }
        catch (UnhandledMatchError $e) { echo $e->getMessage(), "\n"; }';
    $n = 42;
    eval($code);
    eval('echo $n, " "; eval($code);');
    $alias =& $n;
    eval($code);
    eval('echo $n, " "; eval($code);');
}
attached();

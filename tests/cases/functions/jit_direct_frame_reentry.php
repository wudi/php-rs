<?php
declare(strict_types=1);

class Formatter {
    function format(string $text, int $step): ?string {
        static $calls = 0;
        ++$calls;
        if ($step === 0) return null;
        if ($step < 0) throw new DomainException("$text:$calls");
        if ($step === 1) trigger_error($text, E_USER_NOTICE);
        return static::class . ":$text:$step:$calls";
    }

    function run(string $input, $step): ?string {
        return $this->format($input . '!', $step);
    }
}
class ChildFormatter extends Formatter {}

function wide($first, $second, $third, $last = 'end') {
    static $calls = 0;
    return [++$calls, $first, $second, $third, $last];
}

function combine($caller, $text, $step) {
    $answer = $caller->run($text, $step);
    return wide($text, $answer, $text . '?');
}

$f = new ChildFormatter;
for ($i = 0; $i < 180; ++$i) {
    $last = combine($f, "n$i", 2);
}
var_dump($last);

// Reenter a hot site while the outer frame owns a moved string. Exercise
// a native null return, a body exception, and failure during argument checks.
set_error_handler(function ($level, $message) use ($f) {
    var_dump($message, combine($f, 'nested', 3));
    return true;
});
foreach ([0, 1, -1, 'bad', 4] as $step) {
    try {
        var_dump(combine($f, 'outer', $step));
    } catch (DomainException | TypeError $e) {
        echo $e::class, ':', $e->getTrace()[0]['function'], "\n";
    }
}
restore_error_handler();

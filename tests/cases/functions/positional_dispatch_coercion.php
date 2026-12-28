<?php
class DispatchPattern {
    public function __construct(private string &$subject) {}
    public function __toString(): string {
        $this->subject = 'changed';
        return '/(123)/';
    }
}

$subject = '123';
$matches =& $subject;
var_dump(preg_match(new DispatchPattern($subject), $subject, $matches), $subject);
var_dump(preg_match('/^123$/', 123));
var_dump(array_filter(['no', 'yes'], static fn($key) => $key === 1, '2'));
$callback = static fn($m) => '[' . $m[0] . ']';
var_dump(preg_replace_callback('/./', $callback, 'ab', '1', $count), $count);

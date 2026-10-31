<?php
// mail() header building, argument checks and the default sendmail outcome.
// sendmail_path is PHP_INI_SYSTEM, so a differential case cannot redirect it;
// the header errors all happen before the sendmail command runs.
foreach ([
    ['To' => 'x'],
    ['Subject' => 'x'],
    [0 => 'x'],
    ['X' => ['k' => 'v']],
    ['X' => [1]],
    ['X' => "a\nb"],
    ['X' => "a\rb"],
    ['X' => "a\0b"],
    ['*:foo1' => 'x'],
    ['foo2:::' => 'x'],
] as $bad) {
    try {
        mail('to@example.com', 'S', 'B', $bad);
    } catch (Throwable $e) {
        echo $e::class, ': ', $e->getMessage(), "\n";
    }
}

try {
    mail("a\0b", 'S', 'B');
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    mail('a@b', "S\0", 'B');
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    mail('a@b', 'S', 'B', "H\0");
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}

// a header block that folds is accepted; with no sendmail binary the command
// exits non-zero, so the call reports false
var_dump(@mail('to@example.com', 'S', 'B', "X-Fold: a\r\n b"));
var_dump(ini_get('mail.cr_lf_mode'));
var_dump(ini_set('mail.cr_lf_mode', 'lf'));

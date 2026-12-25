<?php
function chooseValue($value, $other) {
    $n = 0;
    $a = $value ?: ++$n;
    $b = $value ?? ++$n;
    $c = ($value ?: $other) ?: ++$n;
    return [$a, $b, $c, $n];
}
function chooseTemporary($row) {
    $n = 0;
    $a = $row[0] ?: ++$n;
    $b = $row[0] ?? ++$n;
    return [$a, $b, $n];
}
function labelResult($value, $row) {
    switch (true) {
        case $value: $a = 1; break;
        case $row[0]: $a = 2; break;
        default: $a = 3;
    }
    switch (false) {
        case $row[0]: $b = 1; break;
        case $value: $b = 2; break;
        default: $b = 3;
    }
    return [$a, $b, match (true) { $value => 1, default => 0 }];
}
// A dynamic boolean subject still uses loose comparison, which does not
// produce the NAN conversion warning of a constant boolean switch.
function dynamicLabelResult($flag, $label) {
    switch ($flag) {
        case $label: return 1;
        default: return 0;
    }
}
function undefinedChoice($ready) {
    if ($ready) $value = 'yes';
    return [$value ?? 'silent', $value ?: 'warn'];
}
function missingLabel($ready) {
    if ($ready) $label = 1;
    switch (true) {
        case $label: return 'hit';
        default: return 'miss';
    }
}
for ($i = 0; $i < 100; ++$i) {
    chooseValue('0', '00');
    chooseTemporary(['text']);
    labelResult(0, [1]);
    dynamicLabelResult(true, 1);
    undefinedChoice(true);
    missingLabel(true);
}

set_error_handler(function ($level, $message, $file, $line) {
    echo "$level $message $line\n";
    return true;
});
foreach ([false, true, null, 0, -1, PHP_INT_MIN, -0.0, 0.25, INF, NAN, '', '0', '00',
          "0\0", "\xff", str_repeat('s', 70), [], [0], new stdClass] as $v) {
    echo bin2hex(serialize(chooseValue($v, '0'))), "\n";
    echo bin2hex(serialize(chooseTemporary([$v]))), "\n";
    echo json_encode([labelResult($v, [0]), labelResult(false, [$v])]), "\n";
}
var_dump(dynamicLabelResult(true, NAN), dynamicLabelResult(false, NAN));
var_dump(undefinedChoice(false), missingLabel(false));
restore_error_handler();

function &getRef(&$v) { return $v; }
function referenceChoice(&$v) {
    $result = getRef($v) ?: 'fallback';
    $v = 'new';
    return $result;
}
for ($i = 0; $i < 100; ++$i) {
    $original = 'old';
    $result = referenceChoice($original);
}
var_dump($original, $result);

class LabelOwner {
    public function __destruct() { echo "drop\n"; }
}
function labelLifetime($create) {
    switch (true) {
        case $create ? [new LabelOwner] : 0: echo "hit\n"; break;
    }
}
for ($i = 0; $i < 100; ++$i) labelLifetime(false);
labelLifetime(true);

set_error_handler(function ($level, $message) { throw new ErrorException($message); });
try {
    chooseTemporary([NAN]);
} catch (ErrorException $e) {
    echo $e->getMessage(), "\n";
}
try {
    labelResult(NAN, [0]);
} catch (ErrorException $e) {
    echo $e->getMessage(), "\n";
}
restore_error_handler();

// Keep the same fetch and branch hot across changes of element type.
function hotLabels($values) {
    $sum = 0;
    for ($i = 0; $i < 512; ++$i) {
        switch (true) {
            case $values[$i & 3]: $sum += 2; break;
            default: $sum += 3;
        }
    }
    return $sum;
}
function hotConditions($v) {
    $sum = 0;
    for ($i = 0; $i < 512; ++$i) {
        if (!$v) ++$sum;
        if ($v && $i) ++$sum;
    }
    return $sum;
}
$str = '0';
var_dump(hotLabels(['0', '', '00', "\0"]), hotLabels(['a', &$str, 0, false]));
$str = '1';
var_dump(hotLabels(['0', &$str, [], [0]]));
$warnings = 0;
set_error_handler(function () use (&$warnings) { ++$warnings; return true; });
var_dump(hotLabels([0.0, NAN, INF, -0.0]), $warnings);
var_dump(hotConditions(NAN), $warnings);
restore_error_handler();
set_error_handler(function ($level, $message) { throw new ErrorException($message); });
try {
    hotLabels([1.0, 0.0, NAN, 2.0]);
} catch (ErrorException $e) {
    echo $e->getMessage(), "\n";
}
restore_error_handler();

// The left operand stays live across a fetch miss or a NAN warning.
function outerProduct($values) {
    $sum = 0;
    for ($i = 0; $i < 512; ++$i) {
        $sum += ($i + 12) * ($values[$i & 3] ? 3 : 4);
    }
    return $sum;
}
$warnings = 0;
set_error_handler(function () use (&$warnings) { ++$warnings; return true; });
var_dump(outerProduct([0.0, NAN, -INF, 2.0]), $warnings);
var_dump(outerProduct(['0', '00', '', "\0"]), outerProduct([1, 0, '0', []]));
restore_error_handler();

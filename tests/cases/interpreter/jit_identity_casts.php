<?php
declare(strict_types=1);

function convertedText($text, $offset) {
    return substr((string) $text, (int) $offset);
}
function convertedArray($items) {
    $copy = (array) $items;
    $copy[] = 'copy';
    return [$items, $copy];
}
function temporaryArray($items) {
    return (array) array_values($items);
}
function castFlags($flag, $n) {
    return [(bool) $flag, (int) $n];
}
function checkEnabled(&$ticks, $ok) {
    assert(++$ticks && $ok, 'check');
}
class CastText {
    public function __toString(): string { return 'text'; }
}
class CastError extends CastText {
    public function __toString(): string { throw new LogicException('conversion'); }
}

$ticks = 0;
for ($i = 0; $i < 200; ++$i) {
    $text = convertedText(str_repeat('a', 10), 1);
    $pair = convertedArray([$i]);
    $temp = temporaryArray(['i' => $i]);
    $flags = castFlags(true, $i);
    checkEnabled($ticks, true);
}
var_dump($text, $pair, $temp, $flags, $ticks);
var_dump(convertedText("a\0b", 1), convertedText(new CastText, '2'));
try { convertedText(new CastError, 1); } catch (LogicException $e) {
    echo $e->getMessage(), "\n";
}
var_dump(convertedArray(null), castFlags('0', '13'));
$n = 1;
[$source, $copy] = convertedArray([&$n]);
$n = 7;
var_dump($source, $copy);

ini_set('zend.assertions', '0');
checkEnabled($ticks, false);
var_dump($ticks);
ini_set('zend.assertions', '1');
try { checkEnabled($ticks, false); } catch (AssertionError $e) {
    echo $e->getMessage(), " ", $ticks, "\n";
}

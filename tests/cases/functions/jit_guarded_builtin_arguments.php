<?php
declare(strict_types=1);

class TextWindow {
    public string $value = "abcdefgh";
    public int $writes = 0;
    function read(): string { return $this->value; }
    function accept(string $s): string {
        ++$this->writes;
        return "[" . $s . "]";
    }
}
class ChangingWindow extends TextWindow {
    public int $reads = 0;
    function read(): string {
        ++$this->reads;
        return "changed";
    }
}

function shorten($window, $n) {
    return $window->accept(substr($window->read(), 0, -$n));
}
function clipEdges($text) {
    return [trim($text), ltrim($text), rtrim($text),
            trim($text, " \t"), ltrim($text, "\0\xff"), rtrim($text, "x\x80y\t"),
            trim($text, 'a..c')];
}
function requireText($text) {
    static $calls = 0;
    ++$calls;
    assert(null !== $text, "missing");
    assert($text === "ready", "wrong value");
    return $calls;
}

$window = new TextWindow;
for ($i = 0; $i < 240; ++$i) {
    $v = shorten($window, $i % 4);
    $edges = clipEdges("a\tb");
    requireText("ready");
}
var_dump($v, $edges);
foreach (["", " ", "\0\xffa\x80y\t", " \t a \t", "\x0cabc\x0b", "\xff", "abcde"] as $text) {
    echo implode(",", array_map('bin2hex', clipEdges($text))), "\n";
}
foreach ([2, "2", true, [], PHP_INT_MIN] as $n) {
    try { var_dump(shorten($window, $n)); }
    catch (Throwable $e) { echo get_class($e), "\n"; }
}
$alt = new ChangingWindow;
var_dump(shorten($alt, 1), $alt->reads, $alt->writes, $window->writes);
foreach ([null, "ready\0", false, "ready"] as $text) {
    try { var_dump(requireText($text)); }
    catch (AssertionError $e) { echo $e->getMessage(), "\n"; }
}
ini_set('zend.assertions', '0');
var_dump(requireText(null));
ini_set('zend.assertions', '1');
try { requireText(null); }
catch (AssertionError $e) { echo $e->getMessage(), "\n"; }

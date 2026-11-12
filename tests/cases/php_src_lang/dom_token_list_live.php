<?php
// requires: dom
$doc = Dom\XMLDocument::createFromString('<root class="A B C D"/>');
$element = $doc->documentElement;
$list = $element->classList;
var_dump($list === $element->classList);
foreach ($list as $index => $token) {
    var_dump($index, $token);
    $list->remove('A', 'C');
}
$list->value = '0 0 X';
var_dump($list->value, $list->length, isset($list[0]), empty($list[0]));

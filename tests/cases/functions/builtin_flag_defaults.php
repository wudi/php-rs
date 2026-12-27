<?php
function decodeFlags($text) {
    return [html_entity_decode($text), htmlspecialchars_decode($text),
        htmlspecialchars($text, encoding: 'UTF-8', double_encode: false)];
}
$text = '&quot;&#039;&lt;&gt;&amp; &copy; <"\'>';
for ($i = 0; $i < 200; ++$i) {
    $result = decodeFlags($text);
}
var_dump($result, html_entity_decode($text, ENT_NOQUOTES));
var_dump(htmlspecialchars("a\xffb"), html_entity_decode(encoding: 'UTF-8', string: $text));
$numbers = [11, 2, 3];
sort($numbers);
var_dump($numbers);
try {
    html_entity_decode($text, encoding: []);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(decodeFlags($text) === $result);

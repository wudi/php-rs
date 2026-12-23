<?php
// Exercise literal addresses on both sides of a 4 KiB boundary.
$body = '';
for ($i = 0; $i < 160; ++$i) {
    $body .= "\$a['item$i'] = $i;\n";
}
eval('function build_items($a) {' . $body . 'return $a;}');
for ($i = 0; $i < 20; ++$i) {
    $items = build_items([]);
}
echo count($items), ' ', $items['item159'], "\n";

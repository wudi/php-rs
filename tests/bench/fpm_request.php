<?php
// The same fixture must produce a fresh counter and identical bytes on every request.
function renderItem(array $item): string {
    return '<li>' . htmlspecialchars($item['name']) . ' '
        . number_format($item['price'], 2) . '</li>';
}
function renderCatalog(array $items): string {
    static $requestCounter = 0;
    $html = '<ul>';
    foreach ($items as $item) {
        if ($item['stock'] > 0) {
            $html .= renderItem($item);
        }
    }
    return ++$requestCounter . $html . '</ul>';
}
$items = [];
for ($i = 0; $i < 200; ++$i) {
    $items[] = ['stock' => $i % 3, 'name' => "Item & $i", 'price' => 1.25 * $i];
}
echo renderCatalog($items);

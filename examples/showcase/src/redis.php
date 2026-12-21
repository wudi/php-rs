<?php
$data = report(cacheStore()->info('server')['redis_version'], function ($category) {
    $sql = 'SELECT p.name, SUM(o.quantity) AS sales FROM orders o JOIN products p ON o.product_id=p.id';
    $query = database()->prepare($sql . ($category ? ' WHERE p.category=?' : '') . ' GROUP BY p.id');
    $query->execute($category ? [$category] : []);

    $store = cacheStore();
    $key = 'ranking:' . bin2hex(random_bytes(12));
    foreach ($query as $product) {
        $store->zAdd($key, $product['sales'], $product['name']);
        $store->expire($key, 60);
    }
    $rows = [];
    foreach ($store->zRevRange($key, 0, -1, true) as $name => $sales) {
        $rows[] = ['rank' => count($rows) + 1, 'product' => $name, 'units_sold' => $sales];
    }
    $store->del($key);
    return $rows;
});
if (PROJECT) {
    echo projectHtml($data);
} else {
    sendJson($data);
}

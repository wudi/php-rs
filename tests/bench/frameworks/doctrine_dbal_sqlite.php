<?php
$corpora = getenv('PHPRS_CORPORA') ?: dirname(__DIR__, 3) . '/target/lsp-corpora';
require $corpora . '/composer-demo/vendor/autoload.php';
use Doctrine\DBAL\DriverManager;

$conn = DriverManager::getConnection(['driver' => 'pdo_sqlite', 'memory' => true]);
$conn->executeStatement('CREATE TABLE products (id INTEGER PRIMARY KEY, sku TEXT, price REAL, stock INT)');
$conn->beginTransaction();
for ($i = 1; $i <= 500; $i++) {
    $conn->insert('products', ['id' => $i, 'sku' => "SKU-$i", 'price' => $i * 1.25, 'stock' => $i % 50]);
}
$conn->commit();

$iterations = max(1, (int)($argv[1] ?? 400));
require dirname(__DIR__) . '/framework_pass.php';
do {
    $t0 = hrtime(true);
    $total = 0.0;
    for ($i = 0; $i < $iterations; $i++) {
        $qb = $conn->createQueryBuilder();
        $rows = $qb->select('id', 'sku', 'price', 'stock')
            ->from('products')
            ->where('stock > :min_stock')
            ->andWhere('id <= :max_id')
            ->setParameter('min_stock', ($i % 20) + 10)
            ->setParameter('max_id', 200)
            ->orderBy('price', 'DESC')
            ->setMaxResults(10)
            ->executeQuery()
            ->fetchAllAssociative();
        foreach ($rows as $row) {
            $total += (float)$row['price'];
        }
    }
    $ms = (hrtime(true) - $t0) / 1e6;
} while (finishFrameworkPass($ms, round($total, 2)));

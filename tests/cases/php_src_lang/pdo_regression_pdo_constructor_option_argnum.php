<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/pdo_constructor_option_argnum.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';

foreach ([false, true] as $useConnectMethod) {
    foreach ([[PDO::ATTR_ERRMODE => 999], [PDO::ATTR_STATEMENT_CLASS => 'PDOStatement']] as $options) {
        putenv("PDOTEST_ATTR=" . serialize($options));
        try {
            PDOTest::factory(PDO::class, $useConnectMethod);
        } catch (Error $e) {
            echo $e::class, ": ", $e->getMessage(), "\n";
        }
    }

    putenv("PDOTEST_ATTR=" . serialize([PDO::ATTR_DEFAULT_FETCH_MODE => PDO::FETCH_NUM]));
    $db = PDOTest::factory(PDO::class, $useConnectMethod);
    var_dump($db->getAttribute(PDO::ATTR_DEFAULT_FETCH_MODE) === PDO::FETCH_NUM);
}
?>

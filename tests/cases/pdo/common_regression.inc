<?php
// Standalone fixture for extracted ext/pdo regressions. Defaults to SQLite;
// PDOTEST_* selects the same Docker database used by the upstream suite.
class PDOTest {
    public static function factory($classname = PDO::class, bool $useConnectMethod = false) {
        $dsn = getenv('PDOTEST_DSN') ?: 'sqlite::memory:';
        $options = getenv('PDOTEST_ATTR');
        $user = getenv('PDOTEST_USER') ?: null;
        $pass = getenv('PDOTEST_PASS') ?: null;
        $options = $options ? unserialize($options) : null;
        $db = $useConnectMethod ? $classname::connect($dsn, $user, $pass, $options)
            : new $classname($dsn, $user, $pass, $options);
        $db->setAttribute(PDO::ATTR_ERRMODE, PDO::ERRMODE_WARNING);
        $db->setAttribute(PDO::ATTR_CASE, PDO::CASE_LOWER);
        $db->setAttribute(PDO::ATTR_STRINGIFY_FETCHES, true);
        return $db;
    }
}

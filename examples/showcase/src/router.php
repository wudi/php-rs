<?php
require __DIR__ . '/common.php';
const FILTERS = [
    'laravel' => ['Processing', 'In transit', 'Delivered'],
    'wordpress' => ['Hiking', 'Camping', 'Cycling'],
    'yii' => ['Hiking', 'Camping', 'Cycling'],
    'symfony' => ['Summit Express', 'Cedar Freight', 'North Parcel'],
    'codeigniter' => ['Beginner', 'Intermediate', 'Advanced'],
    'redis' => ['Hiking', 'Camping', 'Cycling'],
];

function sendJson(array $body, int $code = 200): void
{
    http_response_code($code);
    header('Content-Type: application/json; charset=utf-8');
    echo json_encode($body, JSON_UNESCAPED_UNICODE | JSON_THROW_ON_ERROR);
}

function engineInfo(): array
{
    return [
        'engine' => basename(PHP_BINARY),
        'build' => file(ROOT . '/build.txt', FILE_IGNORE_NEW_LINES)[0],
        'php' => PHP_VERSION,
        'sapi' => PHP_SAPI,
    ];
}

// Only cache query results. Every request still enters the framework and controller.
function report(string $version, callable $query): array
{
    $redis = cacheStore();
    $key = 'examples:en:v2:' . DEMO . ':' . FILTER;
    $refresh = ($_GET['fresh'] ?? '') === '1';
    $cached = $refresh ? false : $redis->get($key);
    if ($cached === false) {
        $rows = $query(FILTER);
        if (!$redis->setex($key, 60, json_encode($rows, JSON_THROW_ON_ERROR))) {
            throw new RuntimeException('Cache write failed');
        }
    } else {
        $rows = json_decode($cached, true, 512, JSON_THROW_ON_ERROR);
    }
    return engineInfo() + [
        'demo' => DEMO, 'version' => $version, 'filters' => FILTERS[DEMO],
        'filter' => FILTER, 'rows' => $rows,
        'cache' => $refresh ? 'REFRESH' : ($cached === false ? 'MISS' : 'HIT'),
        'ttl' => $redis->ttl($key),
        'elapsed_ms' => round((microtime(true) - START) * 1000, 2),
    ];
}

define('START', microtime(true));
$path = parse_url($_SERVER['REQUEST_URI'], PHP_URL_PATH);
header('X-Runtime: ' . basename(PHP_BINARY));
if ($path === '/api/runtime') {
    $mysql = database()->query('SELECT VERSION()')->fetchColumn();
    $redis = cacheStore()->info('server');
    sendJson(engineInfo() + [
        'mysql' => $mysql, 'redis' => $redis['redis_version'],
        'extensions' => get_loaded_extensions(),
        'build_details' => file(ROOT . '/build.txt', FILE_IGNORE_NEW_LINES),
    ]);
    return;
}
define('PROJECT', str_starts_with($path, '/projects/'));
$prefix = PROJECT ? '/projects/' : '/api/';
define('DEMO', rtrim(substr($path, strlen($prefix)), '/'));
if (!str_starts_with($path, $prefix) || !isset(FILTERS[DEMO])) {
    sendJson(['error' => 'Unknown example'], 404);
    return;
}
define('FILTER', $_GET['filter'] ?? '');
if (FILTER !== '' && !in_array(FILTER, FILTERS[DEMO], true)) {
    sendJson(['error' => 'Invalid filter'], 400);
    return;
}
if (PROJECT) {
    require __DIR__ . '/project.php';
}
$_SERVER['SCRIPT_NAME'] = '/index.php';
$_SERVER['PHP_SELF'] = '/index.php';
if (!in_array(DEMO, ['wordpress', 'codeigniter', 'redis'], true)) {
    require ROOT . '/vendor/autoload.php';
}
require __DIR__ . '/' . DEMO . '.php';

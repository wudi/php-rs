<?php
$corpora = getenv('PHPRS_CORPORA') ?: dirname(__DIR__, 3) . '/target/lsp-corpora';
require $corpora . '/composer-demo/vendor/autoload.php';
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\Routing\RouteCollection;
use Symfony\Component\Routing\Route;
use Symfony\Component\Routing\RequestContext;
use Symfony\Component\Routing\Matcher\UrlMatcher;

$routes = new RouteCollection();
for ($r = 0; $r < 40; $r++) {
    $routes->add("api_item_$r", new Route("/api/v1/resource_$r/{id}/{action}", ['_controller' => "Ctrl$r::show"], ['id' => '\d+']));
}
$routes->add('user_orders', new Route('/api/v1/users/{uid}/orders/{oid}', ['_controller' => 'OrderController::detail'], ['uid' => '\d+', 'oid' => '\d+']));
$routes->add('health', new Route('/health', ['_controller' => 'Health::ok']));

$paths = [
    '/api/v1/resource_0/123/view',
    '/api/v1/resource_19/456/edit',
    '/api/v1/resource_39/789/delete',
    '/api/v1/users/42/orders/9001',
    '/health',
];

$iterations = max(1, (int)($argv[1] ?? 400));
require dirname(__DIR__) . '/framework_pass.php';
do {
    $t0 = hrtime(true);
    $hash_acc = 0;
    for ($i = 0; $i < $iterations; $i++) {
        $p = $paths[$i % 5];
        $req = Request::create($p . '?page=' . ($i % 10), 'GET');
        $ctx = (new RequestContext())->fromRequest($req);
        $matcher = new UrlMatcher($routes, $ctx);
        $params = $matcher->match($req->getPathInfo());
        $resp = new JsonResponse(['route' => $params['_route'], 'ctrl' => $params['_controller'], 'page' => $req->query->get('page')]);
        $hash_acc += strlen($resp->getContent());
    }
    $ms = (hrtime(true) - $t0) / 1e6;
} while (finishFrameworkPass($ms, $hash_acc));

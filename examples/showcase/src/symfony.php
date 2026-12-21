<?php
use Doctrine\DBAL\DriverManager;
use Symfony\Bundle\FrameworkBundle\Kernel\MicroKernelTrait;
use Symfony\Component\HttpFoundation\JsonResponse;
use Symfony\Component\HttpFoundation\Request;
use Symfony\Component\HttpFoundation\Response;
use Symfony\Component\HttpKernel\Kernel;
use Symfony\Component\Routing\Loader\Configurator\RoutingConfigurator;

final class ShippingKernel extends Kernel
{
    use MicroKernelTrait;

    private function configureRoutes(RoutingConfigurator $routes): void
    {
        $routes->add('shipping_page', '/projects/symfony/')->controller([self::class, 'shipping']);
        $routes->add('shipping', '/api/symfony')->controller([self::class, 'shipping']);
    }

    public function shipping(): Response
    {
        $data = report(self::VERSION, function ($carrier) {
            $db = DriverManager::getConnection([
                'driver' => 'pdo_mysql', 'host' => 'mysql', 'dbname' => 'showcase',
                'user' => 'showcase', 'password' => password(), 'charset' => 'utf8mb4',
            ]);
            $query = $db->createQueryBuilder()
                ->select('carrier', 'city AS destination', 'COUNT(*) AS deliveries',
                    'ROUND(AVG(transit_hours), 1) AS avg_hours', 'MAX(transit_hours) AS max_hours')
                ->from('orders')->where('status = :status')->setParameter('status', 'Delivered')
                ->groupBy('carrier', 'city')->orderBy('AVG(transit_hours)', 'ASC')
                ->addOrderBy('carrier')->addOrderBy('city');
            if ($carrier) {
                $query->andWhere('carrier = :carrier')->setParameter('carrier', $carrier);
            }
            return $query->executeQuery()->fetchAllAssociative();
        });
        return PROJECT ? new Response(projectHtml($data)) : new JsonResponse($data);
    }
}

$kernel = new ShippingKernel('prod', false);
$request = Request::createFromGlobals();
$response = $kernel->handle($request);
$response->send();
$kernel->terminate($request, $response);

<?php
use CodeIgniter\CodeIgniter;
use CodeIgniter\Model;
use Config\Database;

final class WorkshopModel extends Model
{
    protected $table = 'workshops';
}

$routes->get(PROJECT ? 'projects/codeigniter' : 'api/codeigniter', static function () {
    $data = report(CodeIgniter::CI_VERSION, function ($level) {
        $config = config(Database::class)->default;
        $db = Database::connect(array_replace($config, [
            'hostname' => 'mysql', 'database' => 'showcase',
            'username' => 'showcase', 'password' => password(),
        ]));
        $model = new WorkshopModel($db);
        if ($level) {
            $model->where('level', $level);
        }
        return array_map(fn ($item) => [
            'workshop' => $item['title'], 'city' => $item['city'], 'level' => $item['level'],
            'enrolled' => $item['enrolled'], 'capacity' => $item['capacity'],
            'spots_left' => $item['capacity'] - $item['enrolled'],
        ], $model->orderBy('enrolled', 'DESC')->orderBy('id')->findAll());
    });
    $response = service('response');
    return PROJECT ? $response->setBody(projectHtml($data)) : $response->setJSON($data);
});

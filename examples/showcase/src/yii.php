<?php
use yii\db\ActiveRecord;
use yii\web\Application;
use yii\web\Controller;

defined('YII_DEBUG') or define('YII_DEBUG', false);
require ROOT . '/vendor/yiisoft/yii2/Yii.php';

final class Stock extends ActiveRecord
{
    public static function tableName()
    {
        return 'products';
    }
}

final class InventoryController extends Controller
{
    public function actionIndex()
    {
        $data = report(Yii::getVersion(), function ($category) {
            $items = Stock::find()->andFilterWhere(['category' => $category])->orderBy('stock')->all();
            return array_map(fn ($item) => [
                'sku' => sprintf('SKU-%03d', $item->id), 'product' => $item->name,
                'category' => $item->category, 'warehouse' => $item->warehouse,
                'price' => '$' . $item->price, 'stock' => $item->stock,
            ], $items);
        });
        return PROJECT ? projectHtml($data) : $this->asJson($data);
    }
}

(new Application([
    'id' => 'stock', 'basePath' => ROOT, 'runtimePath' => ROOT . '/var',
    'controllerMap' => ['inventory' => InventoryController::class],
    'components' => [
        'request' => ['scriptUrl' => '/index.php', 'cookieValidationKey' => hash_hmac('sha256', 'yii', password())],
        'urlManager' => ['enablePrettyUrl' => true, 'showScriptName' => false,
            'enableStrictParsing' => true,
            'rules' => [
                'api/yii' => 'inventory/index',
                ['pattern' => 'projects/yii', 'route' => 'inventory/index', 'suffix' => '/'],
            ],
        ],
        'db' => [
            'class' => yii\db\Connection::class, 'dsn' => 'mysql:host=mysql;dbname=showcase',
            'username' => 'showcase', 'password' => password(), 'charset' => 'utf8mb4',
        ],
    ],
]))->run();

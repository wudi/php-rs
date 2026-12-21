<?php
use Illuminate\Database\Eloquent\Model;
use Illuminate\Foundation\Application;
use Illuminate\Http\Request;
use Illuminate\Support\Facades\Route;

final class Product extends Model {}

final class Order extends Model
{
    public function product()
    {
        return $this->belongsTo(Product::class);
    }
}

$app = Application::configure(basePath: ROOT)->withRouting(using: function () {
    Route::get(PROJECT ? '/projects/laravel' : '/api/laravel', function () {
        config([
            'database.default' => 'mysql',
            'database.connections.mysql.host' => 'mysql',
            'database.connections.mysql.database' => 'showcase',
            'database.connections.mysql.username' => 'showcase',
            'database.connections.mysql.password' => password(),
        ]);
        $data = report(Application::VERSION, function ($status) {
            return Order::with('product')
                ->when($status, fn ($q) => $q->where('status', $status))
                ->orderByDesc('id')->get()
                ->map(fn (Order $order) => [
                    'order' => '#' . $order->id, 'product' => $order->product->name,
                    'quantity' => $order->quantity, 'destination' => $order->city,
                    'total' => '$' . ($order->quantity * $order->product->price),
                    'status' => $order->status,
                ])->all();
        });
        return PROJECT ? response(projectHtml($data)) : response()->json($data);
    });
})->create();
$app->handleRequest(Request::capture());

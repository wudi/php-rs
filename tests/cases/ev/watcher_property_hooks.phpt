--TEST--
Ev retry timer subclass exposes declared and materialized properties to PHP hooks
--EXTENSIONS--
ev
--FILE--
<?php
class RetryTimer extends EvTimer {
    public string $label { get => 'retry'; }
}

$timer = new RetryTimer(60, 2, static function (): void {}, 'job', 1);
$timer->stop();
$timer->set(8, 2);
echo json_encode($timer), "\n";
echo json_encode(get_object_vars($timer)), "\n";
echo json_encode((array) $timer), "\n";

// Changing the timer does not refresh the materialized property buckets.
$timer->set(9, 2);
echo json_encode($timer), "\n";
$vars = get_object_vars($timer);
var_dump(count($vars), $vars['remaining']);
unset($vars['remaining']);
var_dump(count($vars), $vars['remaining']);
echo var_export($timer, true), "\n";

// Iteration creates a new native view after its declared entries are prepared.
foreach ($timer as $name => $value) {
    echo "$name=", json_encode($value), "\n";
}
try {
    foreach ($timer as &$value) {
    }
} catch (Error $error) {
    echo $error->getMessage(), "\n";
}

class PayloadTimer extends EvTimer {
    public $data { get => 'PHP getter'; }

    protected string $description {
        get {
            echo "protected getter\n";
            return 'payload timer';
        }
    }

    public function descriptionFromObjectVars(): string {
        return get_object_vars($this)['description'];
    }
}

$payloadTimer = new PayloadTimer(60, 0, static function (): void {}, 'native');
$payloadTimer->stop();
var_dump($payloadTimer->data);
$payload = &$payloadTimer->data;
$payload = 'reference';
var_dump($payloadTimer->data);
$replacement = 'replacement';
$payloadTimer->data = &$replacement;
$replacement = 'rebound';
var_dump($payload, $payloadTimer->data, get_object_vars($payloadTimer)['data']);
var_dump($payloadTimer->descriptionFromObjectVars());
try {
    unset($payloadTimer->data);
} catch (Error $error) {
    echo $error->getMessage(), "\n";
}
?>
--EXPECT--
{"is_active":null,"data":null,"is_pending":null,"priority":null,"repeat":null,"remaining":null,"label":"retry"}
{"is_active":null,"data":null,"is_pending":null,"priority":null,"repeat":null,"remaining":null,"label":"retry"}
{"is_active":false,"data":"job","is_pending":false,"priority":1,"repeat":2,"remaining":8}
{"is_active":null,"data":null,"is_pending":null,"priority":null,"repeat":null,"remaining":null,"label":"retry","is_active":false,"data":"job","is_pending":false,"priority":1,"repeat":2,"remaining":8}
int(13)
float(8)
int(12)
NULL
\RetryTimer::__set_state(array(
   'is_active' => NULL,
   'data' => NULL,
   'is_pending' => NULL,
   'priority' => NULL,
   'repeat' => NULL,
   'remaining' => NULL,
   'label' => 'retry',
   'is_active' => false,
   'data' => 'job',
   'is_pending' => false,
   'priority' => 1,
   'repeat' => 2.0,
   'remaining' => 8.0,
))
is_active=null
data=null
is_pending=null
priority=null
repeat=null
remaining=null
label="retry"
is_active=false
data="job"
is_pending=false
priority=1
repeat=2
remaining=9
Cannot create reference to property RetryTimer::$label
string(6) "native"
string(9) "reference"
string(9) "reference"
string(7) "rebound"
string(7) "rebound"
protected getter
string(13) "payload timer"
Cannot unset hooked property PayloadTimer::$data

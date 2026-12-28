<?php
declare(strict_types=1);

function offsets($row, $key) {
    $a = $row[$key] ?? 'default';
    $b = isset($row[$key]) ? $row[$key] : 'unset';
    $c = array_key_exists($key, $row) ? $row[$key] : 'missing';
    return [$a, $b, $c];
}
function exact($row, $key): string { return $row[$key]; }
function scan($rows, $key = null, $value = null) {
    static $visits = 0;
    ++$visits;
    $out = [];
    foreach ($rows as $key => $value) {
        $out[$key] = $value->data['v'] ?? '-';
    }
    return $out;
}
class Plain { public array $data = ['v' => 'plain']; }
class Observed extends Plain {
    public array $data {
        get { echo "get\n"; return ['v' => 'observed']; }
    }
}
class Interrupt extends Plain {
    public array $data {
        get { throw new RuntimeException('stop'); }
    }
}

$item = new Plain;
$packed = [$item, $item, $item];
$cursor = new ArrayIterator($packed);
for ($i = 0; $i < 180; ++$i) {
    $r = scan($cursor);
    $p = scan($packed);
    $v = offsets(['v' => 'a'], 'v');
    exact(['v' => 'b'], 'v');
}
var_dump($r, $p, $v);
$alias = 'initial';
$row = [0 => &$alias, '01' => null, -2 => false, 9 => ['copy']];
$copy = $row;
unset($row[9]);
$row[9] = 'new';
foreach (['0', '01', '-2', 9, '9', '-0', 'absent'] as $key) {
    var_dump(offsets($row, $key));
}
$key = '0';
$index =& $key;
$alias = null;
var_dump(offsets($copy, $index), offsets($copy, 9));
$alias = 'changed';
var_dump(exact($copy, $index));
try { exact($row, -2); } catch (TypeError $e) { echo "strict\n"; }
set_error_handler(function ($code, $message) { throw new ErrorException($message); });
try { exact($row, 'absent'); } catch (ErrorException $e) { echo $e->getMessage(), "\n"; }
restore_error_handler();

$dynamic = new stdClass;
$dynamic->data = ['v' => 'dynamic'];
$rows = $packed;
unset($rows[1]);
$rows['01'] =& $dynamic;
$rows[str_repeat('k', 24)] = new Observed;
$rows[-4] = $item;
var_dump(scan($rows, str_repeat('old', 9), $item), scan($packed));
$cursor = new ArrayIterator($rows);
var_dump(scan($cursor), $cursor->valid());
$dynamic = new Interrupt;
try { scan($cursor); } catch (RuntimeException $e) {
    var_dump($e->getMessage(), $cursor->key());
}
$dynamic = $item;
var_dump(scan($cursor), scan([]));

<?php
class ValueMap {
    public int $writes = 0;
    public array $items {
        set {
            ++$this->writes;
            $this->items = $value;
        }
    }
    public function get(string $name, mixed $default = null): mixed {
        return array_key_exists($name, $this->items) ? $this->items[$name] : $default;
    }
}
class InheritedMap extends ValueMap {}
class ChangedMap extends ValueMap {
    public array $items {
        set {
            $this->writes += 10;
            $this->items = $value + ['key' => 'changed'];
        }
    }
}
function probeValues(ValueMap $map, array $data) {
    $map->items = $data;
    return [$map->get('key', 'missing'), $map->get('01'), $map->get('1', 42), $map->get('')];
}
$map = new InheritedMap;
for ($i = 0; $i < 160; ++$i) {
    $v = probeValues($map, ['key' => null, '01' => 'padded', 1 => 'int', '' => false]);
}
var_dump($v, $map->writes);
$v = 'first';
$before = probeValues($map, ['key' => &$v]);
$v = 'second';
var_dump($before, $map->get('key'), probeValues($map, []));
$other = new ChangedMap;
var_dump(probeValues($other, []), $other->writes);
try {
    $map->items = 42;
} catch (TypeError $e) {
    echo get_class($e), ':', $map->writes, "\n";
}

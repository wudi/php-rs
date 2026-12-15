<?php
// php-src engine test: bug75079.phpt. Recreate the typed mapping closure for each
// invocation, including after a different consumer has run the same body.
trait SelfMapper {
    function mapSelf(self ...$values) {
        return array_map(function (self $value): self {
            return $value;
        }, $values);
    }
    function mapper() {
        return static fn(self $item): self => $item;
    }
}
class LeftMapper { use SelfMapper; }
class RightMapper { use SelfMapper; }
$left = new LeftMapper;
$right = new RightMapper;
$count = 0;
for ($i = 0; $i < 300; ++$i) {
    foreach ([$left, $right] as $receiver) {
        $result = $receiver->mapSelf($receiver, $receiver);
        $count += (int)($result === [$receiver, $receiver]);
        $fn = $receiver->mapper();
        $count += (int)($fn($receiver) === $receiver);
        unset($fn);
    }
}
var_dump($count);
foreach ([[$left, $right], [$right, $left]] as [$receiver, $other]) {
    try {
        array_map($receiver->mapper(), [$receiver, $other]);
    } catch (TypeError $e) {
        echo get_class($receiver), " rejected ", get_class($other), "\n";
    }
}

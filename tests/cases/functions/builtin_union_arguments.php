<?php
declare(strict_types=1);

function checkCondition(bool $condition, mixed $description) {
    return assert($condition, $description);
}

for ($i = 0; $i < 180; ++$i) {
    checkCondition(true, "valid");
}
$failure = new RuntimeException("original");
foreach (["message", null, $failure, 1, [], new stdClass, "again"] as $description) {
    foreach ([true, false] as $condition) {
        try {
            var_dump(checkCondition($condition, $description));
        } catch (Throwable $error) {
            var_dump(get_class($error), $error->getMessage(), $error === $failure);
        }
    }
}

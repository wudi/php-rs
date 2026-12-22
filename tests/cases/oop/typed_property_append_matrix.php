<?php
class AppendMatrix {
    public int $i;
    public string $s;
    public bool $b;
    public stdClass $object;
    public ArrayAccess $access;
    public ?int $nullable;
    public array $a;
    public array|int $union;
    public iterable $iterable;
    public mixed $any;
}

foreach ((new ReflectionClass(AppendMatrix::class))->getProperties() as $property) {
    $name = $property->getName();
    $states = ['initial', 'unset'];
    if ($property->getType()->allowsNull()) $states[] = 'null';
    foreach ($states as $state) {
        foreach (['append', 'index'] as $op) {
            $box = new AppendMatrix;
            if ($state === 'unset') unset($box->$name);
            if ($state === 'null') $box->$name = null;
            echo "$name/$state/$op ";
            try {
                if ($op === 'append') $box->$name[] = 7;
                else $box->{$name}[0] = 7;
            } catch (Throwable $e) {
                echo $e::class, ' ', $e->getMessage(), ' ', $e->getFile(), ':', $e->getLine(), ' ';
            } finally {
                echo json_encode([$property->isInitialized($box), isset($box->$name), get_object_vars($box)]), "\n";
            }
        }
    }
}

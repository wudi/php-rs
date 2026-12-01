<?php

class Row {
    public string $label;
    public ?string $note = null;
}

$class = new ReflectionClass(Row::class);
$label = $class->getProperty('label');
$note = $class->getProperty('note');

foreach (['one', 'two'] as $value) {
    $row = $class->newLazyGhost(function (Row $row) use ($value) {
        $row->label = $value;
    });
    var_dump($label->isInitialized($row), $class->isUninitializedLazyObject($row), $row->label);
}

$proxy = $class->newLazyProxy(function () {
    $row = new Row();
    $row->label = 'proxy';
    return $row;
});
var_dump($note->isInitialized($proxy), $label->isInitialized($proxy), $proxy->label);

$row = $class->newLazyGhost(function () {
    echo "initialized\n";
});
$label->skipLazyInitialization($row);
var_dump($label->isInitialized($row), $class->isUninitializedLazyObject($row));
var_dump($note->isInitialized($row), $class->isUninitializedLazyObject($row));

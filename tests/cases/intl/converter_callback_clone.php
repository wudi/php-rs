<?php
// requires: intl

class CloneTrackingConverter extends UConverter
{
    public int $cloneEvents = 0;

    public function toUCallback(int $reason, string $source, string $codeUnits, &$error): string|int|array|null
    {
        if ($reason === self::REASON_CLONE) {
            echo $this->getSourceEncoding(), "\n";
            $this->cloneEvents++;
        }
        return parent::toUCallback($reason, $source, $codeUnits, $error);
    }
}

$original = new CloneTrackingConverter('ascii', 'utf-8');
$copy = clone $original;
var_dump($original->cloneEvents, $copy->cloneEvents);
var_dump(bin2hex($copy->convert("a\xc1\xa1b")));

$uninitialized = (new ReflectionClass(UConverter::class))->newInstanceWithoutConstructor();
try {
    clone $uninitialized;
} catch (Error $error) {
    echo $error->getMessage(), "\n";
}

<?php

var_dump(class_exists(OrdinaryDate::class, false));
class OrdinaryDate extends DateTime
{
    public function newMethod(): UnusedType {}
}

var_dump(class_exists(DeferredDate::class, false));
spl_autoload_register(static function ($name) {
    echo "autoload $name\n";
    if ($name === 'DateResult') {
        class DateResult extends DateTime {}
    }
});
class DeferredDate extends DateTime
{
    public static function createFromFormat($format, $datetime, $timezone = null): DateResult {}
}
var_dump(class_exists(DeferredDate::class, false));

echo "before invalid declaration\n";
class InvalidDate extends DateTime
{
    public static function createFromFormat($format, $datetime, $timezone = null): UnavailableDate {}
}

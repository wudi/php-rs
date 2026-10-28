<?php
// Uri exception classes, UrlValidationError, and the readonly-object rules
$err = new Uri\WhatWg\UrlValidationError("ctx", Uri\WhatWg\UrlValidationErrorType::HostMissing, true);
var_dump($err);
echo $err->context, ' ', $err->type->name, ' ', var_export($err->failure, true), "\n";

foreach ([
    fn() => $err->__construct("again", Uri\WhatWg\UrlValidationErrorType::PortInvalid, false),
    fn() => $err->context = "x",
    function () use ($err) {
        $err->failure = false;
    },
] as $fn) {
    try {
        $fn();
        echo "no error\n";
    } catch (Throwable $e) {
        echo $e::class, ': ', $e->getMessage(), "\n";
    }
}
var_dump($err->context);

$prev = new Exception("prev");
$ex = new Uri\WhatWg\InvalidUrlException("message", [$err], 42, $prev);
echo $ex->getMessage(), ' ', $ex->getCode(), ' ', $ex->getPrevious()?->getMessage(), "\n";
var_dump($ex->errors);
var_dump($ex instanceof Uri\InvalidUriException, $ex instanceof Uri\UriException, $ex instanceof Exception);
try {
    new Uri\WhatWg\InvalidUrlException("m", [new stdClass]);
} catch (Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
try {
    new Uri\WhatWg\InvalidUrlException("m", [$err => 1]);
} catch (Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
$ex2 = new Uri\WhatWg\InvalidUrlException();
var_dump($ex2->getMessage(), $ex2->errors, $ex2->getPrevious());
try {
    $ex->__construct("second");
} catch (Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
echo $ex->getMessage(), "\n";

// readonly URI objects reject a second construction and direct property writes
$u = Uri\Rfc3986\Uri::parse("https://a/");
try {
    $u->__construct("https://b/");
} catch (Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
try {
    $u->path = "/x";
} catch (Throwable $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
var_dump($u->toString());

// enum cases and error hierarchy
var_dump(Uri\UriComparisonMode::cases());
var_dump(Uri\UriComparisonMode::ExcludeFragment instanceof UnitEnum, Uri\UriComparisonMode::IncludeFragment->name);
var_dump(defined('Uri\UriComparisonMode::Nope'));
$err2 = new Uri\UriError("e");
var_dump($err2 instanceof Error);
var_dump((new ReflectionClass(Uri\Rfc3986\Uri::class))->isFinal(), (new ReflectionClass(Uri\WhatWg\Url::class))->isReadOnly());

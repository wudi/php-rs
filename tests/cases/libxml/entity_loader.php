<?php
var_dump(libxml_disable_entity_loader());
var_dump(libxml_disable_entity_loader(false));
var_dump(libxml_get_external_entity_loader());

function loader($public, $system, $context)
{
    return null;
}

var_dump(libxml_set_external_entity_loader('loader'));
var_dump(libxml_get_external_entity_loader());
var_dump(libxml_set_external_entity_loader(null));
var_dump(libxml_get_external_entity_loader());

try {
    libxml_set_external_entity_loader(1);
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
try {
    libxml_set_external_entity_loader('nope');
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}

try {
    libxml_set_streams_context('x');
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
$f = fopen('php://memory', 'r');
try {
    libxml_set_streams_context($f);
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
$c = stream_context_create();
var_dump(libxml_set_streams_context($c));
var_dump(libxml_set_streams_context($c));

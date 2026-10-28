<?php
declare(strict_types=1);

// ---------------- rejected handler types ----------------
$p = xml_parser_create();
foreach ([true, 10, 1.5, new stdClass(), []] as $bad) {
    try {
        xml_set_element_handler($p, $bad, null);
    } catch (TypeError $e) {
        echo $e::class, ': ', $e->getMessage(), "\n";
    }
    try {
        xml_set_processing_instruction_handler($p, $bad);
    } catch (TypeError $e) {
        echo $e::class, ': ', $e->getMessage(), "\n";
    }
}
try {
    xml_set_object($p, true);
} catch (TypeError $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
try {
    xml_set_element_handler(new stdClass(), null, null);
} catch (TypeError $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}

// ---------------- a non-callable string needs xml_set_object() ----------------
try {
    xml_set_element_handler($p, 'no_such_method', null);
} catch (ValueError $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
xml_set_object($p, new stdClass());
try {
    xml_set_element_handler($p, 'no_such_method', null);
} catch (ValueError $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}

// ---------------- empty strings unset the handler ----------------
class H
{
    public function onStart($p, $n)
    {
        echo "start $n\n";
    }
}
$p = xml_parser_create();
xml_set_object($p, new H());
var_dump(xml_set_element_handler($p, 'onStart', ''));
var_dump(xml_parse($p, '<a/>', true));

// ---------------- weak mode coerces scalars to method names ----------------

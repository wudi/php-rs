<?php
// requires: ffi
// PHP obtains PCRE_VERSION from the loaded library. The header versions
// can differ when a distribution updates PCRE2 without rebuilding PHP.
$version = PCRE_VERSION;
try {
    $lib = FFI::cdef('int pcre2_config_8(uint32_t what, void *where);');
    $buffer = $lib->new('char[128]');
    $lib->pcre2_config_8(11, $buffer); // PCRE2_CONFIG_VERSION
    $version = FFI::string($buffer);
} catch (FFI\Exception $e) {
    // A PHP build with private PCRE2 symbols exposes only the PHP constants.
}
var_dump(PCRE_VERSION === $version);
$constants = (new ReflectionExtension('pcre'))->getConstants();
var_dump($constants['PCRE_VERSION'] === $version);
var_dump(is_int(PCRE_VERSION_MAJOR), is_int(PCRE_VERSION_MINOR));

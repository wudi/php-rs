<?php

/** @generate-class-entries */

// The implemented subset supports owned integer data; native calls are pending.
namespace {
    final class FFI
    {
        public static function cdef(string $code = "", ?string $lib = null): FFI {}
        public static function new(FFI\CType|string $type, bool $owned = true, bool $persistent = false): FFI\CData {}
    }
}

namespace FFI {
    final class CData
    {
    }

    final class CType
    {
    }

    class Exception extends \Error
    {
    }

    final class ParserException extends Exception
    {
    }
}

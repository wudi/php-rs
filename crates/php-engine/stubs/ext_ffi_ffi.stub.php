<?php

/** @generate-class-entries */

namespace {
    /** @not-serializable */
    final class FFI
    {
        /** @cvalue __BIGGEST_ALIGNMENT__ */
        public const int __BIGGEST_ALIGNMENT__ = UNKNOWN;
        public static function cdef(string $code = "", ?string $lib = null): FFI {}
        public static function load(string $filename): ?FFI {}
        public static function scope(string $name): FFI {}
        public static function new(FFI\CType|string $type, bool $owned = true, bool $persistent = false): FFI\CData {}
        public static function cast(FFI\CType|string $type, mixed $ptr): FFI\CData {}
        public static function type(string $type): FFI\CType {}
        public static function typeof(FFI\CData $ptr): FFI\CType {}
        public static function arrayType(FFI\CType $type, array $dimensions): FFI\CType {}
        public static function addr(FFI\CData $ptr): FFI\CData {}
        public static function free(FFI\CData $ptr): void {}
        public static function sizeof(FFI\CData|FFI\CType $ptr): int {}
        public static function alignof(FFI\CData|FFI\CType $ptr): int {}
        public static function memcpy(FFI\CData $to, mixed $from, int $size): void {}
        public static function memcmp(mixed $ptr1, mixed $ptr2, int $size): int {}
        public static function memset(FFI\CData $ptr, int $value, int $size): void {}
        public static function string(FFI\CData $ptr, ?int $size = null): string {}
        public static function isNull(FFI\CData $ptr): bool {}
    }
}

namespace FFI {
    /** @not-serializable */
    final class CData
    {
    }

    /** @not-serializable */
    final class CType
    {
        public const int TYPE_VOID = 0;
        public const int TYPE_FLOAT = 1;
        public const int TYPE_DOUBLE = 2;
        public const int TYPE_LONGDOUBLE = 3;
        public const int TYPE_UINT8 = 4;
        public const int TYPE_SINT8 = 5;
        public const int TYPE_UINT16 = 6;
        public const int TYPE_SINT16 = 7;
        public const int TYPE_UINT32 = 8;
        public const int TYPE_SINT32 = 9;
        public const int TYPE_UINT64 = 10;
        public const int TYPE_SINT64 = 11;
        public const int TYPE_ENUM = 12;
        public const int TYPE_BOOL = 13;
        public const int TYPE_CHAR = 14;
        public const int TYPE_POINTER = 15;
        public const int TYPE_FUNC = 16;
        public const int TYPE_ARRAY = 17;
        public const int TYPE_STRUCT = 18;
        public const int ATTR_CONST = 1;
        public const int ATTR_VARIADIC = 4;
        public const int ATTR_INCOMPLETE_ARRAY = 8;
        public const int ATTR_VLA = 16;
        public const int ABI_DEFAULT = 0;
        public const int ATTR_UNION = 32;
        public const int ATTR_PACKED = 64;

        public function getName(): string {}
        public function getKind(): int {}
        public function getSize(): int {}
        public function getAlignment(): int {}
        public function getAttributes(): int {}
        public function getEnumKind(): int {}
        public function getStructFieldNames(): array {}
        public function getStructFieldOffset(string $name): int {}
        public function getStructFieldType(string $name): CType {}
        public function getArrayElementType(): CType {}
        public function getArrayLength(): int {}
        public function getPointerType(): CType {}
        public function getFuncABI(): int {}
        public function getFuncReturnType(): CType {}
        public function getFuncParameterCount(): int {}
        public function getFuncParameterType(int $index): CType {}
    }

    class Exception extends \Error
    {
    }

    final class ParserException extends Exception
    {
    }
}

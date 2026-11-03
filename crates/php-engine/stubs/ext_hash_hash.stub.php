<?php

/** @generate-class-entries */

/**
 * @var int
 * @cvalue PHP_HASH_HMAC
 */
const HASH_HMAC = UNKNOWN;

/** @refcount 1 */
function hash(string $algo, string $data, bool $binary = false, array $options = []): string {}

/** @refcount 1 */
function hash_file(string $algo, string $filename, bool $binary = false, array $options = []): string|false {}

/**
 * @refcount 1
 */
function hash_hmac(string $algo, string $data, #[\SensitiveParameter] string $key, bool $binary = false): string {}

/**
 * @refcount 1
 */
function hash_hmac_file(string $algo, string $filename, #[\SensitiveParameter] string $key, bool $binary = false): string|false {}

/**
 * @refcount 1
 */
function hash_init(string $algo, int $flags = 0, #[\SensitiveParameter] string $key = "", array $options = []): HashContext {}

function hash_update(HashContext $context, string $data): true {}

/** @param resource $stream */
function hash_update_stream(HashContext $context, $stream, int $length = -1): int {}

/** @param resource|null $stream_context */
function hash_update_file(HashContext $context, string $filename, $stream_context = null): bool {}

/** @refcount 1 */
function hash_final(HashContext $context, bool $binary = false): string {}

/** @refcount 1 */
function hash_copy(HashContext $context): HashContext {}

/**
 * @return array<int, string>
 * @compile-time-eval
 * @refcount 1
 */
function hash_algos(): array {}

/**
 * @return array<int, string>
 * @compile-time-eval
 * @refcount 1
 */
function hash_hmac_algos(): array {}

/**
 * @refcount 1
 */
function hash_pbkdf2(string $algo, #[\SensitiveParameter] string $password, string $salt, int $iterations, int $length = 0, bool $binary = false, array $options = []): string {}

function hash_equals(#[\SensitiveParameter] string $known_string, #[\SensitiveParameter] string $user_string): bool {}

/**
 * @refcount 1
 */
function hash_hkdf(string $algo, #[\SensitiveParameter] string $key, int $length = 0, string $info = "", string $salt = ""): string {}

#ifdef PHP_MHASH_BC
#[\Deprecated(since: '8.1')]
function mhash_get_block_size(int $algo): int|false {}

/**
 * @refcount 1
 */
#[\Deprecated(since: '8.1')]
function mhash_get_hash_name(int $algo): string|false {}

/**
 * @refcount 1
 */
#[\Deprecated(since: '8.1')]
function mhash_keygen_s2k(int $algo, string $password, string $salt, int $length): string|false {}

#[\Deprecated(since: '8.1')]
function mhash_count(): int {}

/**
 * @refcount 1
 */
#[\Deprecated(since: '8.1')]
function mhash(int $algo, string $data, ?string $key = null): string|false {}
#endif

final class HashContext
{
    private function __construct() {}

    public function __serialize(): array {}

    public function __unserialize(array $data): void {}

    public function __debugInfo(): array {}
}

// registered by the reference build, missing from this stub
const MHASH_ADLER32 = UNKNOWN;
const MHASH_CRC32 = UNKNOWN;
const MHASH_CRC32B = UNKNOWN;
const MHASH_CRC32C = UNKNOWN;
const MHASH_FNV132 = UNKNOWN;
const MHASH_FNV164 = UNKNOWN;
const MHASH_FNV1A32 = UNKNOWN;
const MHASH_FNV1A64 = UNKNOWN;
const MHASH_GOST = UNKNOWN;
const MHASH_HAVAL128 = UNKNOWN;
const MHASH_HAVAL160 = UNKNOWN;
const MHASH_HAVAL192 = UNKNOWN;
const MHASH_HAVAL224 = UNKNOWN;
const MHASH_HAVAL256 = UNKNOWN;
const MHASH_JOAAT = UNKNOWN;
const MHASH_MD2 = UNKNOWN;
const MHASH_MD4 = UNKNOWN;
const MHASH_MD5 = UNKNOWN;
const MHASH_MURMUR3A = UNKNOWN;
const MHASH_MURMUR3C = UNKNOWN;
const MHASH_MURMUR3F = UNKNOWN;
const MHASH_RIPEMD128 = UNKNOWN;
const MHASH_RIPEMD160 = UNKNOWN;
const MHASH_RIPEMD256 = UNKNOWN;
const MHASH_RIPEMD320 = UNKNOWN;
const MHASH_SHA1 = UNKNOWN;
const MHASH_SHA224 = UNKNOWN;
const MHASH_SHA256 = UNKNOWN;
const MHASH_SHA384 = UNKNOWN;
const MHASH_SHA512 = UNKNOWN;
const MHASH_SNEFRU256 = UNKNOWN;
const MHASH_TIGER = UNKNOWN;
const MHASH_TIGER128 = UNKNOWN;
const MHASH_TIGER160 = UNKNOWN;
const MHASH_WHIRLPOOL = UNKNOWN;
const MHASH_XXH128 = UNKNOWN;
const MHASH_XXH3 = UNKNOWN;
const MHASH_XXH32 = UNKNOWN;
const MHASH_XXH64 = UNKNOWN;

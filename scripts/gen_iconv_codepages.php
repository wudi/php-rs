<?php
/**
 * Run with -n on the macOS and Linux reference CLIs:
 *   php -n scripts/gen_iconv_codepages.php probe > platform.json
 * Then generate the tables and format them with rustfmt --edition 2024:
 *   php -n scripts/gen_iconv_codepages.php emit macos.json linux.json
 */

function probe(string $charset): array
{
    $locale = ICONV_IMPL === 'glibc' ? 'C.UTF-8' : 'C';
    if (!in_array(ICONV_IMPL, ['libiconv', 'glibc'], true) || !setlocale(LC_CTYPE, $locale)) {
        throw new RuntimeException('Use a reference CLI with libiconv or glibc.');
    }
    $decode = [];
    $valid = [];
    $deferred = [];
    for ($byte = 0; $byte < 256; ++$byte) {
        $text = @iconv($charset, 'UTF-8', chr($byte));
        $decode[] = $text === false ? 0xFFFF : mb_ord($text, 'UTF-8');
        if ($text !== false) {
            if (mb_strlen($text, 'UTF-8') !== 1) {
                throw new RuntimeException('Expected one codepoint per byte.');
            }
            $valid[$byte] = $text;
            if (iconv_strlen(chr($byte), $charset) === 0) {
                $deferred[] = $decode[$byte];
            }
        }
    }
    sort($deferred);
    $compositions = [];
    foreach ($valid as $first => $left) {
        foreach ($valid as $second => $right) {
            $text = iconv($charset, 'UTF-8', chr($first) . chr($second));
            if ($text === $left . $right) {
                continue;
            }
            if ($text === false || mb_strlen($text, 'UTF-8') !== 1) {
                throw new RuntimeException('Expected a composed codepoint.');
            }
            $compositions[] = [$decode[$first], $decode[$second], mb_ord($text, 'UTF-8')];
        }
    }
    sort($compositions);
    $strict = [];
    $transliteration = [];
    $replacement = ICONV_IMPL === 'glibc' ? '?' : false;
    for ($point = 0; $point <= 0x10FFFF; ++$point) {
        $text = mb_chr($point, 'UTF-8');
        if ($text === false) {
            continue;
        }
        $plain = @iconv('UTF-8', $charset, $text);
        if ($point < 0x80 && $plain !== $text) {
            throw new RuntimeException('Expected an ASCII-compatible code page.');
        }
        if ($point >= 0x80 && $plain !== false) {
            $strict[] = [$point, bin2hex($plain)];
        }
        $converted = @iconv('UTF-8', $charset . '//TRANSLIT', $text);
        if ($point < 0x80 && $converted !== $text) {
            throw new RuntimeException('Expected ASCII transliteration to be an identity.');
        }
        if ($converted !== ($plain === false ? $replacement : $plain)) {
            $transliteration[] = [$point, $converted === false ? null : bin2hex($converted)];
        }
    }
    return [
        'implementation' => ICONV_IMPL,
        'version' => ICONV_VERSION,
        'decode' => $decode,
        'deferred' => $deferred,
        'compositions' => $compositions,
        'strict' => $strict,
        'transliteration' => $transliteration,
        'replacement' => $replacement === false ? null : bin2hex($replacement),
    ];
}

function rust_bytes(string $hex): string
{
    return 'b"' . implode('', array_map(static fn(string $byte): string => '\\x' . strtoupper($byte),
        str_split($hex, 2))) . '"';
}

function emit_platform(array $data, string $target): void
{
    $cfg = "#[cfg($target)]\n";
    echo $cfg, "static CP1258_DEFERRED: &[u32] = &[\n";
    foreach (array_chunk($data['deferred'], 8) as $row) {
        echo '    ', implode(', ', array_map(static fn(int $point): string => sprintf('0x%X', $point), $row)), ",\n";
    }
    echo "];\n\n", $cfg, "static CP1258_COMPOSITIONS: &[Composition] = &[\n";
    foreach ($data['compositions'] as [$first, $second, $composed]) {
        printf("    ((0x%X, 0x%X), 0x%X),\n", $first, $second, $composed);
    }
    echo "];\n\n", $cfg, "static CP1258_STRICT: &[Mapping] = &[\n";
    foreach ($data['strict'] as [$point, $bytes]) {
        printf("    (0x%X, %s),\n", $point, rust_bytes($bytes));
    }
    echo "];\n\n", $cfg, "static CP1258_TRANSLITERATION: &[Transliteration] = &[\n";
    foreach ($data['transliteration'] as [$point, $bytes]) {
        printf("    (0x%X, %s),\n", $point, $bytes === null ? 'None' : 'Some(' . rust_bytes($bytes) . ')');
    }
    echo "];\n\n", $cfg, 'static CP1258_REPLACEMENT: Option<&[u8]> = ',
        $data['replacement'] === null ? 'None' : 'Some(' . rust_bytes($data['replacement']) . ')', ";\n\n";
}

if ($argc === 2 && $argv[1] === 'probe') {
    echo json_encode(probe('Windows-1258'), JSON_THROW_ON_ERROR), "\n";
    exit;
}
if ($argc !== 4 || $argv[1] !== 'emit') {
    fwrite(STDERR, "Usage: gen_iconv_codepages.php probe | emit macos.json linux.json\n");
    exit(1);
}

$macos = json_decode(file_get_contents($argv[2]), true, flags: JSON_THROW_ON_ERROR);
$linux = json_decode(file_get_contents($argv[3]), true, flags: JSON_THROW_ON_ERROR);
if ($macos['implementation'] !== 'libiconv' || $linux['implementation'] !== 'glibc'
    || $macos['decode'] !== $linux['decode']) {
    throw new RuntimeException('Expected matching byte tables from the macOS and Linux references.');
}

echo "// Generated by scripts/gen_iconv_codepages.php from libiconv ", $macos['version'],
    " and glibc ", $linux['version'], ".\n";
echo "// Do not edit by hand.\n\nstatic CP1258_DECODE: [u16; 256] = [\n";
foreach (array_chunk($macos['decode'], 8) as $row) {
    echo '    ', implode(', ', array_map(static fn(int $point): string => sprintf('0x%04X', $point), $row)), ",\n";
}
echo "];\n\n";
emit_platform($macos, 'not(target_os = "linux")');
emit_platform($linux, 'target_os = "linux"');

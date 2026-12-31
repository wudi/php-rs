//! Inputs reused by the optional HTTP, FPM, WASI and profiling checks.
//! Compiling this module standalone exports the very same source bytes.
macro_rules! sources {
    ($($(#[$attr:meta])* $name:ident, $path:literal, $source:literal;)*) => {
        $(
            #[cfg(test)]
            $(#[$attr])*
            pub(crate) const $name: &str = $source;
        )*

        #[cfg(not(test))]
        fn main() -> std::io::Result<()> {
            let root = std::env::args_os().nth(1).expect("output directory");
            for (path, source) in [$(($path, $source)),*] {
                let file = std::path::Path::new(&root).join(path);
                std::fs::create_dir_all(file.parent().unwrap())?;
                std::fs::write(file, source)?;
            }
            Ok(())
        }
    };
}

sources! {
    BASICS_INCLUDE_REPLACED_FILE, "basics/include_replaced_file.php", r#"<?php
$path = tempnam(sys_get_temp_dir(), 'inc');
$link = $path . '.link';
$next = $path . '.next';
try {
    file_put_contents($path, '<?php return "one";');
    symlink($path, $link);
    var_dump(include $link);
    var_dump(include_once $path);
    file_put_contents($next, '<?php return "two";');
    rename($next, $path);
    clearstatcache(true);
    var_dump(require $link);
    var_dump(require_once $path);
    unlink($path);
    mkdir($path);
    clearstatcache(true);
    var_dump(@include $link);
    rmdir($path);
    clearstatcache(true);
    var_dump(@include $link);
    file_put_contents($path, '<?php return "end";');
    clearstatcache(true);
    var_dump(include 'file://' . $path);
} finally {
    @unlink($link);
    @unlink($next);
    @unlink($path);
    @rmdir($path);
}
"#;
    FILEINFO_CDF_MASTER_SAT, "fileinfo/cdf_master_sat.php", r#"<?php
// The first three sectors contain the master allocation table, the regular
// allocation table, and an empty directory, respectively.
$header = "\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1" . str_repeat("\0", 16)
    . pack('v5', 0x3e, 3, 0xfffe, 9, 6) . str_repeat("\0", 10)
    . pack('V8', 1, 2, 0, 4096, -2, 0, 0, 1)
    . str_repeat(pack('V', -1), 109);
$master = pack('V', 1) . str_repeat(pack('V', -1), 126) . pack('V', -2);
$table = pack('V3', -4, -3, -2) . str_repeat(pack('V', -1), 125);
$directory = str_repeat("\0", 512);
$detector = new finfo();
foreach ([
    $header . $master . $table . $directory,
    $header . substr($master, 0, -1),
    $header . pack('V', 0x7fffffff) . substr($master, 4) . $table . $directory,
] as $sample) {
    var_dump($detector->buffer($sample));
}

function cdfEntry(string $name, int $sector, int $size): string
{
    $encoded = '';
    foreach (str_split($name) as $byte) {
        $encoded .= $byte . "\0";
    }
    return str_pad($encoded, 64, "\0") . pack('vCC', strlen($encoded) + 2, 2, 1)
        . str_repeat("\0", 48) . pack('V3', $sector, $size, 0);
}

$table = substr_replace($table, pack('V', -2), 12, 4);
$fileHeader = cdfEntry('FileHeader', 3, 17);
$hwp = str_pad('HWP Document File', 512, "\0");
foreach ([
    $fileHeader,
    $fileHeader . cdfEntry('FileHeader', 0x7fffffff, 17),
    cdfEntry('FileHeaderExtra', 3, 17),
    cdfEntry('PowerPoint', 3, 17),
] as $entries) {
    $sample = $header . $master . $table . str_pad($entries, 512, "\0") . $hwp;
    var_dump($detector->buffer($sample));
}

function cdfSummary(array $properties): string
{
    $index = $values = '';
    foreach ($properties as $id => $value) {
        $index .= pack('V2', $id, 8 + 8 * count($properties) + strlen($values));
        $values .= $value;
    }
    $section = pack('V2', 8 + strlen($index . $values), count($properties)) . $index . $values;
    return pack('v4', 0xfffe, 0, 0x0106, 2) . str_repeat("\0", 16)
        . pack('V', 1) . str_repeat("\0", 16) . pack('V', 48) . $section;
}

$summary = cdfSummary([
    1 => pack('Vv', 2, 1252),
    2 => pack('V2', 0x1e, 6) . "Title\0",
    3 => pack('V2', 0x1f, 8) . "S\0u\0b\0\0\0",
    4 => pack('Vg', 4, 1.25),
    5 => pack('Ve', 5, -2.5),
    10 => pack('VP', 0x40, 610000000),
    14 => pack('V2', 3, -42),
    15 => pack('V2', 0x13, 0xffffffff),
    18 => pack('V2', 0x1e, 15) . "Microsoft Word\0",
]);
foreach ([
    $summary,
    substr_replace($summary, pack('V', 0xffffffff), 44, 4),
    substr_replace($summary, pack('V', 7), 60, 4),
    cdfSummary([2 => pack('V2', 0x101e, 0)]),
    cdfSummary([2 => pack('V2', 0x101e, 2) . pack('V', 4) . "abc\0"]),
] as $properties) {
    $directory = str_pad(cdfEntry("\x05SummaryInformation", 3, 512), 512, "\0");
    $sample = $header . $master . $table . $directory . str_pad($properties, 512, "\0");
    var_dump($detector->buffer($sample), (new finfo(FILEINFO_MIME_TYPE))->buffer($sample));
}

$directory = str_pad(cdfEntry("\x05DocumentSummaryInformation", 3, 512), 512, "\0");
$sample = $header . $master . $table . $directory . str_pad($summary, 512, "\0");
var_dump($detector->buffer($sample), (new finfo(FILEINFO_MIME_TYPE))->buffer($sample));
"#;
    FILEINFO_CDF_SHORT_STREAM, "fileinfo/cdf_short_stream.php", r#"<?php
function cdfMiniEntry(string $name, int $kind, int $sector, int $size): string {
    $encoded = '';
    foreach (str_split($name) as $byte) $encoded .= $byte . "\0";
    return str_pad($encoded, 64, "\0") . pack('vCC', strlen($encoded) + 2, $kind, 1)
        . str_repeat("\0", 48) . pack('V3', $sector, $size, 0);
}
function cdfMiniSample(int $sector, int $rootSize, bool $cycle = false): string {
    $header = "\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1" . str_repeat("\0", 16)
        . pack('v5', 0x3e, 3, 0xfffe, 9, 6) . str_repeat("\0", 10)
        . pack('V8', 1, 1, 0, 4096, 3, 1, -2, 0)
        . pack('V', 0) . str_repeat(pack('V', -1), 108);
    $table = pack('V4', -3, -2, -2, -2) . str_repeat(pack('V', -1), 124);
    $directory = cdfMiniEntry('Root Entry', 5, 2, $rootSize)
        . cdfMiniEntry('FileHeader', 2, $sector, 17);
    $mini = str_pad('HWP Document File', 512, "\0");
    $shortTable = pack('V', $cycle ? 0 : -2) . str_repeat(pack('V', -1), 127);
    return $header . $table . str_pad($directory, 512, "\0") . $mini . $shortTable;
}
$file = tempnam(sys_get_temp_dir(), 'finfo-mini');
try {
    foreach ([[0, 512, false], [8, 512, false], [0, 0, false], [0, 512, true]] as $args) {
        $sample = cdfMiniSample(...$args);
        file_put_contents($file, $sample);
        foreach ([FILEINFO_NONE, FILEINFO_MIME_TYPE] as $flags) {
            $detector = new finfo($flags);
            var_dump($detector->buffer($sample), $detector->file($file));
        }
    }
} finally { unlink($file); }
"#;
    FILEINFO_COMPILED_HEADER_FALLBACK, "fileinfo/compiled_header_fallback.php", r#"<?php
$magic = tempnam(sys_get_temp_dir(), 'finfo-header-errors');
try {
    file_put_contents($magic, "0 string HEAD fallback\n");
    foreach ([
        str_repeat("\0", 432),
        pack('V4', 0xf11e041c, 18, 0, 0) . str_repeat("\0", 416),
        pack('V4', 0xf11e041c, 19, 0, 0) . str_repeat("\0", 417),
        pack('V4', 0xf11e041c, 19, 1, 0) . str_repeat("\0", 416),
    ] as $bytes) {
        file_put_contents($magic . '.mgc', $bytes);
        set_error_handler(function ($severity, $message) use ($magic) {
            echo $severity, ' ', str_replace($magic, '<magic>', $message), "\n";
        });
        try {
            var_dump((new finfo(FILEINFO_NONE, $magic))->buffer("HEAD\0"));
        } finally {
            restore_error_handler();
        }
    }
} finally {
    unlink($magic . '.mgc');
    unlink($magic);
}
"#;
    FILEINFO_DATABASE_SORT_PROXIES, "fileinfo/database_sort_proxies.php", r#"<?php
$magic = tempnam(sys_get_temp_dir(), 'finfo-sort-proxies');
try {
    foreach ([0, 1, 3, 17, 65, 129] as $count) {
        $rules = '';
        for ($i = 0; $i < $count; ++$i) {
            $group = ($i * 7) % 5;
            $rules .= "0 string HEAD group-$group\n>4 byte =1 child-$i\n";
        }
        $rules .= "0 default x fallback\n!:strength +1\n";
        file_put_contents($magic, $rules);
        set_error_handler(function ($severity, $message) use ($magic) {
            echo $severity, ' ', str_replace($magic, '<magic>', $message), "\n";
        });
        try {
            $detector = finfo_open(FILEINFO_CONTINUE, $magic);
            var_dump($detector === false ? false : $detector->buffer("HEAD\x01\0"));
        } finally {
            restore_error_handler();
        }
    }
} finally {
    unlink($magic);
}
"#;
    FILEINFO_DATABASE_SORT_TIES, "fileinfo/database_sort_ties.php", r#"<?php
$magic = tempnam(sys_get_temp_dir(), 'finfo-sort-ties');
try {
    foreach ([3, 17, 33] as $count) {
        $rules = '';
        for ($i = 0; $i < $count; ++$i) {
            $rules .= "0 string HEAD same\n>4 byte =1 child-$i\n";
        }
        file_put_contents($magic, $rules);
        $detector = new finfo(FILEINFO_CONTINUE, $magic);
        var_dump($detector->buffer("HEAD\x01\0"));
    }
} finally {
    unlink($magic);
}
"#;
    FILEINFO_DER_RULES, "fileinfo/der_rules.php", r#"<?php
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-der');
try {
    foreach ([
        ['int1=2a', "\x02\x01\x2a\0"],
        ['int2=2a', "\x02\x01\x2a\0"],
        ['utf8_str=x', "\x0c\x03hey\0"],
        ['ia5_str3=abc', "\x16\x81\x03abc"],
        ['utc_time=x', "\x17\x0d260101123456Z\0"],
        ['seq', "\x30\x82\x01"],
        ['date1=2a', "\x1f\x01\x2a\0"],
        ['0xf80=2a', "\x1f\x80\x01\x2a\0"],
    ] as [$pattern, $input]) {
        file_put_contents($magic, "0 der $pattern recognized %s\n");
        $detector = new finfo(FILEINFO_NONE, $magic);
        var_dump($detector->buffer($input));
    }
    file_put_contents($magic, "0 der seq container\n>&0 der int1=x child %s\n");
    $detector = new finfo(FILEINFO_NONE, $magic);
    var_dump($detector->buffer("\x30\x04\x02\x01\x2a\0\0"));
} finally {
    unlink($magic);
}
"#;
    FILEINFO_DIAGNOSTIC_NEWLINES, "fileinfo/diagnostic_newlines.php", r#"<?php
$magic = tempnam(sys_get_temp_dir(), 'finfo-diagnostic-newlines');
try {
    foreach (['search/0', 'string/s', 'regex/W'] as $type) {
        file_put_contents($magic, "0 $type ABC matched\n");
        set_error_handler(function ($severity, $message) use ($magic) {
            echo $severity, ' ', bin2hex(str_replace($magic, '<magic>', $message)), "\n";
        });
        try {
            var_dump(finfo_open(FILEINFO_NONE, $magic));
        } finally {
            restore_error_handler();
        }
    }
} finally {
    unlink($magic);
}
"#;
    FILEINFO_EVAL_TAIL_VIEWS, "fileinfo/eval_tail_views.php", r#"<?php
// Search ranges are relative to the active tail buffer, not the front window.
$magic = tempnam(sys_get_temp_dir(), 'finfo-view-magic');
$file = tempnam(sys_get_temp_dir(), 'finfo-view-data');
try {
    file_put_contents($magic, "-10 regex/16/b ABC regex=[%s]\n-10 search/16/b ABC search=[%s]\n");
    $detector = new finfo(FILEINFO_CONTINUE | FILEINFO_RAW, $magic);
    foreach ([32, 7 * 1024 * 1024 + 32] as $size) {
        $stream = fopen($file, 'wb');
        fseek($stream, $size - 10);
        fwrite($stream, "xxABCTAIL\x01");
        fclose($stream);
        var_dump($detector->file($file));
    }
} finally {
    unlink($magic);
    unlink($file);
}
"#;
    FILEINFO_EVAL_VIEWS, "fileinfo/eval_views.php", r#"<?php
// Regex/search/DER views and numeric snapshots follow the active input view.
$magic = tempnam(sys_get_temp_dir(), 'finfo-views');
try {
    file_put_contents($magic, <<<'MAGIC'
0 string/b HEAD header
>4 regex/32/b ABC regex=[%s]
>>&0 string/b TAIL regex-next
>4 search/16/b ABC search=[%s]
>>&0 string/b TAIL search-next
>4 lelong x word=%x
>4 use detail
0 name detail
>0 regex/32/b ABC named=[%s]
>>&0 string/b TAIL named-next
0 string/b WRAP
>4 indirect x nested:
0 der int1=x der=[%s]
>&0 string/b TAIL der-next
MAGIC
    );
    $detector = new finfo(FILEINFO_NONE, $magic);
    foreach (["HEADxxABCTAIL\x01", "WRAPHEADxxABCTAIL\x01", "HEADABC\x01",
              "\x02\x01\x2aTAIL\x01", "HEADzzABCTAIL\x01"] as $sample) {
        var_dump($detector->buffer($sample));
    }
} finally {
    unlink($magic);
}
"#;
    FILEINFO_FORMAT_BOUNDARIES, "fileinfo/format_boundaries.php", r#"<?php
$magic = tempnam(sys_get_temp_dir(), 'finfo-format-bounds');
$oldTZ = getenv('TZ');
putenv('TZ=UTC');
try {
    foreach ([
        ['ubyte x value=[%u]', "\xff\0"],
        ['byte x value=[%d]', "\x80\0"],
        ['ulequad x value=[%llu]', pack('P', -1)],
        ['lequad x value=[%lld]', pack('P', PHP_INT_MIN)],
        ['ubyte x value=[%c]', "\0\0"],
        ['ubyte x value=[%c]', "\xff\0"],
        ['ledouble x value=[%.12g]', pack('e', -2.5)],
        ['string/b x value=[%8.3s]', "\x01abcdef\0ignored"],
    ] as [$rule, $sample]) {
        file_put_contents($magic, "0 $rule\n");
        foreach ([FILEINFO_NONE, FILEINFO_RAW] as $flags) {
            var_dump((new finfo($flags, $magic))->buffer($sample));
        }
    }
    file_put_contents($magic, "0 leqdate x date=[%s]\n");
    $detector = new finfo(FILEINFO_NONE, $magic);
    foreach ([-62198755200, -62167219200, 253402300799, 253402300800, PHP_INT_MIN] as $seconds) {
        var_dump($detector->buffer(pack('P', $seconds)));
    }
    ob_start();
    require __DIR__ . '/cdf_master_sat.php';
    ob_end_clean();
    $detector = new finfo();
    foreach ([116444736000000000, 132223104000000000, PHP_INT_MAX] as $ticks) {
        $properties = cdfSummary([10 => pack('VP', 0x40, $ticks)]);
        $directory = str_pad(cdfEntry("\x05SummaryInformation", 3, 512), 512, "\0");
        $sample = $header . $master . $table . $directory . str_pad($properties, 512, "\0");
        var_dump($detector->buffer($sample));
    }
} finally {
    unlink($magic);
    putenv($oldTZ === false ? 'TZ' : "TZ=$oldTZ");
}
"#;
    FILEINFO_OWNED_DATABASE, "fileinfo/owned_database.php", r#"<?php
// Both compiled sets, mixed string/numeric endian fields, and independent owners.
function dbRecord(bool $big, int $level, int $kind, int $offset, string $value,
                  string $description, bool $numeric = false): string {
    $record = str_repeat("\0", 432);
    $record = substr_replace($record, pack($big ? 'n' : 'v', $level), 0, 2);
    $record[2] = "\x20";
    $record[4] = '=';
    $record[5] = chr(strlen($value));
    $record[6] = chr($kind);
    $record = substr_replace($record, pack($big ? 'N' : 'V', $offset), 12, 4);
    $operand = $numeric ? pack($big ? 'J' : 'P', 0x01020304) : $value;
    $record = substr_replace($record, $operand, 32, strlen($operand));
    return substr_replace($record, $description, 160, strlen($description));
}
function dbImage(bool $big, string $description): string {
    return str_pad(pack($big ? 'N4' : 'V4', 0xf11e041c, 19, 2, 2), 432, "\0")
        . dbRecord($big, 0, 5, 0, 'HEAD', $description)
        . dbRecord($big, 1, 46, 4, 'detail', '')
        . dbRecord($big, 0, 45, 0, 'detail', '')
        . dbRecord($big, 1, 8, 0, '', 'word %x', true);
}
$path = tempnam(sys_get_temp_dir(), 'finfo-owner-db');
try {
    foreach ([false, true] as $big) {
        file_put_contents($path, dbImage($big, 'original'));
        $old = new finfo(FILEINFO_NONE, $path);
        file_put_contents($path, dbImage($big, 'replacement'));
        $new = new finfo(FILEINFO_NONE, $path);
        foreach ([$old, $new] as $detector) {
            var_dump($detector->buffer('HEAD' . pack('N', 0x01020304)));
            var_dump($detector->buffer('HEAD' . pack('N', 0x01020305)));
        }
        unset($old, $new, $detector);
    }
} finally {
    unlink($path);
}
"#;
    FILEINFO_OWNED_STORAGE, "fileinfo/owned_storage.php", r#"<?php
// Grow named continuation storage, then nest independently owned output buffers.
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-owned');
try {
    $rules = "0 string/b HEAD root\n>4 use deep\n>4 byte =1 restored\n";
    $rules .= "0 string/b WRAP\n>4 indirect x nested: \n0 name deep\n";
    for ($level = 1; $level <= 48; ++$level) {
        $rules .= str_repeat('>', $level) . ($level - 1) . " byte =1 l$level\n";
    }
    file_put_contents($magic, $rules);
    $sample = 'HEAD' . str_repeat("\x01", 48);
    $detector = new finfo(FILEINFO_NONE, $magic);
    foreach ([FILEINFO_NONE, FILEINFO_RAW, FILEINFO_CONTINUE | FILEINFO_RAW] as $flags) {
        $detector->__construct($flags, $magic);
        foreach ([$sample, 'WRAPWRAP' . $sample, "HEAD\x01\0", $sample] as $bytes) {
            var_dump($detector->buffer($bytes));
        }
    }
} finally {
    unlink($magic);
}
"#;
    FILEINFO_PARSER_CURSOR_BOUNDS, "fileinfo/parser_cursor_bounds.php", r#"<?php
$magic = tempnam(sys_get_temp_dir(), 'finfo-cursor-bounds');
try {
    foreach ([
        '0', '(0', '(0.l', '(0.l)', '(0.l+(', '(0.l+(-', '(0.l+(-1)', '(0.l+(-1))',
        '-0x0', '0x', '+', '&0',
    ] as $offset) {
        file_put_contents($magic, "$offset byte =65 matched\n");
        set_error_handler(function ($severity, $message) use ($magic) {
            echo $severity, ' ', str_replace($magic, '<magic>', rtrim($message, "\n")), "\n";
        });
        try {
            $detector = finfo_open(FILEINFO_NONE, $magic);
            var_dump($detector === false ? false : $detector->buffer("A\0\0\0"));
        } finally {
            restore_error_handler();
        }
    }
    foreach ([
        'quad =12ULH trailing', 'quad =18446744073709551616 overflow',
        'double =1e999 overflow', 'double =1e-999 underflow',
        'string/ value', 'string/c/ value', 'search/0 ABC zero-range',
        'string AB\\ trailing', 'string AB\\x trailing',
    ] as $body) {
        file_put_contents($magic, "0 $body\n");
        set_error_handler(function ($severity, $message) use ($magic) {
            echo $severity, ' ', str_replace($magic, '<magic>', rtrim($message, "\n")), "\n";
        });
        try {
            $detector = finfo_open(FILEINFO_NONE, $magic);
            var_dump($detector === false ? false : $detector->buffer("ABC\0\0\0\0\0"));
        } finally {
            restore_error_handler();
        }
    }
} finally {
    unlink($magic);
}
"#;
    FILEINFO_RECURSION_STATE, "fileinfo/recursion_state.php", r#"<?php
$magic = tempnam(sys_get_temp_dir(), 'finfo-recursion');
try {
    foreach ([3, 99, 100] as $depth) {
        $rules = "0 string/b NAME root\n>4 use hop0\n0 string/b WRAP\n>4 indirect x nested:\n0 string/b DATA leaf\n";
        for ($i = 0; $i < $depth; ++$i) {
            $rules .= "0 name hop$i\n";
            $rules .= $i + 1 < $depth ? '>0 use hop' . ($i + 1) . "\n" : ">0 string/b DATA end\n";
        }
        file_put_contents($magic, $rules);
        foreach ([FILEINFO_NONE, FILEINFO_CONTINUE] as $flags) {
            $detector = new finfo($flags, $magic);
            echo "depth=$depth flags=$flags\n";
            foreach (["NAMEDATA\x01", "DATA\x01", str_repeat('WRAP', 3) . "DATA\x01",
                str_repeat('WRAP', 51) . "DATA\x01", "DATA\x01"] as $sample) {
                var_dump($detector->buffer($sample));
            }
        }
    }
} finally { unlink($magic); }
"#;
    FILEINFO_STATE_REENTRY, "fileinfo/state_reentry.php", r#"<?php
// A stream callback may use the same detector before the outer classification.
class FinfoStateStream {
    public $context;
    private int $offset = 0;
    private string $data = "HEAD\x01";
    public function stream_open($path, $mode, $options, &$opened_path): bool {
        $GLOBALS['inner'] = $GLOBALS['detector']->buffer("HEAD\x01");
        $GLOBALS['detector']->set_flags(FILEINFO_RAW);
        return true;
    }
    public function stream_read($count): string {
        $GLOBALS['inner'] = $GLOBALS['detector']->buffer("HEAD\x01");
        $bytes = substr($this->data, $this->offset, $count);
        $this->offset += strlen($bytes);
        return $bytes;
    }
    public function stream_eof(): bool { return $this->offset >= strlen($this->data); }
    public function stream_stat(): array { return []; }
    public function stream_cast($cast_as) { return false; }
}
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-reentry');
try {
    file_put_contents($magic, "0 string/b HEAD root\n>4 byte =1 child\n");
    $detector = new finfo(FILEINFO_NONE, $magic);
    stream_wrapper_register('finfo-state', FinfoStateStream::class);
    var_dump($detector->file('finfo-state://sample'));
    var_dump($inner, $detector->buffer("HEAD\x01"));
    stream_wrapper_unregister('finfo-state');
} finally {
    unlink($magic);
}
"#;
    FILEINFO_TAIL_BOUNDS, "fileinfo/tail_bounds.php", r#"<?php
$magic = tempnam(sys_get_temp_dir(), 'finfo-tail-rules');
$file = tempnam(sys_get_temp_dir(), 'finfo-tail-data');
try {
    file_put_contents($magic, "-32 string T whole\n-3 string END suffix\n-40 byte x beyond\n0 string T front\n");
    $detector = new finfo(FILEINFO_CONTINUE | FILEINFO_RAW, $magic);
    foreach ([0, 1, 2, 3, 31, 32, 33] as $size) {
        $bytes = str_repeat('T', $size);
        if ($size >= 3) $bytes = substr($bytes, 0, -3) . 'END';
        file_put_contents($file, $bytes);
        echo "$size:";
        var_dump($detector->file($file));
        var_dump($detector->buffer($bytes));
    }
} finally {
    unlink($magic);
    unlink($file);
}
"#;
    FUNCTIONS_OWNED_ATTACHED_SLOTS, "functions/owned_attached_slots.php", r#"<?php
$fixture=tempnam(sys_get_temp_dir(),'owned-frame-');
file_put_contents($fixture,'<?php $local .= ":include"; $created="new"; return [$local,$argument];');
function ownedAttachedSlots($fixture,$argument) {
    $local='start';
    $included=include $fixture;
    $evaluated=eval('$local .= ":eval"; $argument .= ":changed"; return [$local,$created];');
    return [$included,$evaluated,$local,$argument,$created];
}
try {
    echo json_encode(ownedAttachedSlots($fixture,'argument')),"\n";
    echo json_encode(ownedAttachedSlots($fixture,'again')),"\n";
} finally { unlink($fixture); }
"#;
    MEMORY_REQUEST_ACCOUNTING, "memory/request_accounting.php", r#"<?php
// The first allocation in a warm worker must count even before a script
// lowers its limit. Compare the direction of change across heap layouts.
foreach (['128M', '32M', '128M'] as $limit) {
    ini_set('memory_limit', $limit);
    memory_reset_peak_usage();
    $before = memory_get_usage();
    $values = range(0, 30000);
    $live = memory_get_usage();
    $peak = memory_get_peak_usage();
    unset($values);
    $after = memory_get_usage();
    printf("%s %d %d %d\n", ini_get('memory_limit'), $live > $before, $peak >= $live, $after < $live);
}
"#;
    OOP_PROPERTY_LITERAL_PATHS, "oop/property_literal_paths.php", r#"<?php
class PathDefaults {
    public static array $paths = [
        'src'.'Dir' => __DIR__ . '/..' . '/lib',
        'nested' => [__FILE__ . ".php", 'a' . "\0" . "b", "1" . "0" => "a" . "b", "k" => "end"],
        '0'.'1' => "x"."y",
    ];
    public static string $tag = 'item' . '-id';
    public array $items = [[__DIR__ . '/one'], ['file' => (__FILE__ . '.tail')]];
    public const PATHS = [__DIR__ . '/constant', 'k' . 'ey' => __FILE__ . '/other'];
}
debug_zval_dump(PathDefaults::$paths);
debug_zval_dump(PathDefaults::$tag);
$a = new PathDefaults;
$b = new PathDefaults;
$a->items[0][0] .= '-changed';
$paths = &PathDefaults::$paths;
$paths['nested'][0] = 'changed';
$defaults = (new ReflectionClass(PathDefaults::class))->getDefaultProperties();
$defaults['paths']['nested'][1] = 'independent';
var_dump($b->items, PathDefaults::$paths, PathDefaults::PATHS);
var_dump((new ReflectionProperty(PathDefaults::class, 'paths'))->getDefaultValue());

trait TraitPaths {
    public array $files = [__CLASS__ . '/self', __DIR__ . '/other'];
}
class FirstUse { use TraitPaths; }
class SecondUse { use TraitPaths; }
var_dump((new FirstUse)->files, (new SecondUse)->files);
class LatePath {
    public array $files = [__DIR__ . '/base', LATE_PATH . '/tail'];
}
define('LATE_PATH', 'late');
var_dump((new LatePath)->files);
"#;
    PCRE_CAPTURE_STORAGE, "pcre/capture_storage.php", r#"<?php
$subject = "a ab b abc";
foreach (['~(a)?(b)?(c)?~', '~(?J)(?:(?<x>a)|(?<x>b))(?<tail>c)?~', '~(a)(*MARK:ok)(b)?~'] as $pattern) {
    foreach ([0, PREG_OFFSET_CAPTURE, PREG_UNMATCHED_AS_NULL, PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL] as $flags) {
        preg_match($pattern, $subject, $first, $flags);
        preg_match_all($pattern, $subject, $rows, PREG_SET_ORDER | $flags);
        preg_match_all($pattern, $subject, $columns, PREG_PATTERN_ORDER | $flags);
        $callback = [];
        preg_replace_callback($pattern, function ($matches) use (&$callback) {
            $callback[] = $matches;
            return "";
        }, $subject, -1, $count, $flags);
        echo serialize([$first, $rows, $columns, $callback, $count]), "\n";
        if (isset($first['x']) && is_array($first['x'])) {
            $first['x'][0] = "changed";
            var_dump($first[1], $rows[0][1]);
        }
    }
}
var_dump(preg_split('~(:)(:)?~', 'aa::b:c', -1, PREG_SPLIT_DELIM_CAPTURE | PREG_SPLIT_OFFSET_CAPTURE));
"#;
    PHP_SRC_LANG_DENSE_CASE_DISPATCH, "php_src_lang/dense_case_dispatch.php", r#"<?php
function choose($x) {
    try {
        return match ($x) {
            -4 => 'a', -3 => 'b', -2 => 'first', -2 => 'second',
            '-2' => 'string', 0 => 'zero', 1 => 'one', 2 => 'two', 4 => 'four',
        };
    } catch (UnhandledMatchError $e) {
        return $e->getMessage();
    } finally {
        echo "checked ";
    }
}
function loose($x) {
    switch ($x) {
        case -4: return 'min';
        case -3: return 'low';
        case -2: echo 'first ';
        case -2: return 'fallthrough';
        case 0: return 'zero';
        case 2: return 'two';
        case 4: return 'four';
        default: return 'miss';
    }
}
foreach ([-4, -3, -2, '-2', '-2e0', -1, 0, 1, 2, 3, 4, true, null, 2.0, PHP_INT_MIN, PHP_INT_MAX] as $x) {
    echo choose($x), ' ', loose($x), "\n";
}
$code = 'return match ($subject) {
    -4 => 40, -3 => 30, -2 => 20, -1 => 10,
    0 => 0, 1 => 1, 2 => 2, 3 => 3, default => 99
};';
$path = tempnam(sys_get_temp_dir(), 'dispatch');
try {
    file_put_contents($path, '<?php ' . $code);
    foreach ([-4, 0, 3, 99, '3'] as $subject) {
        $load = include $path;
        echo $load, ' ', eval($code), "\n";
    }
} finally {
    unlink($path);
}

function two_sites($k) {
    $a = match ($k) {
        0 => 10, 1 => 11, 2 => 12, 3 => 13, 4 => 14,
        5 => 15, 6 => 16, 7 => 17, default => -1
    };
    $b = match ($k) {
        'a' => 20, 'key' => 21, 'b' => 22, 'key' => 23, 'c' => 24,
        'd' => 25, 'e' => 26, 'f' => 27, default => -2
    };
    return [$a, $b];
}
foreach ([1, 'key', 'f', 7, '1', 'unknown'] as $k) {
    echo json_encode(two_sites($k)), "\n";
}
"#;
    PHP_SRC_LANG_INDEXED_CASE_LIMITS, "php_src_lang/indexed_case_limits.php", r#"<?php

function mark_match(mixed $x): string {
    return match ($x) {
        '01' => 's01', 1 => 'i1', '1e0' => 'sci', " 1 " => 'ws',
        NAN => 'nan', true => 'true', null => 'null', default => 'other',
    };
}

foreach (['01', 1, '1e0', ' 1 ', NAN, true, null, 7] as $v) {
    echo mark_match($v), "\n";
}

// Duplicate labels are resolved by the first matching arm; references retain identity.
$a = 1;
echo match ($a) { 1 => 'first', 1 => 'second', default => 'miss' }, "\n";
$ref =& $a;
echo match ($ref) { 1 => 'ref', default => 'miss' }, "\n";

try {
    echo match (99) { 1, 2 => 'hit' }, "\n";
} catch (UnhandledMatchError $e) {
    echo get_class($e), "\n";
}

// Integer and non-numeric string chains exercise both ends and a middle miss.
foreach ([0, 7, 15, 16, 24, 25, 'x0', 'x7', 'x15', 'x16', 'x24', 'x25', 'miss'] as $v) {
    switch ($v) {
        case 0: case 1: case 2: case 3: case 4: case 5: case 6: case 7:
            echo "I-low\n"; break;
        case 8: case 9: case 10: case 11: case 12: case 13: case 14: case 15:
            echo "I-high\n"; break;
        default: echo "I-miss\n";
    }
}
foreach (['x0', 'x1', 'x2', 'x3', 'x4', 'x5', 'x6', 'x7', 'x8', 'x9', 'x10', 'x11', 'x12', 'x13', 'x14', 'x15'] as $v) {
    switch ($v) {
        case 'x0': case 'x1': case 'x2': case 'x3': case 'x4': case 'x5': case 'x6': case 'x7':
            echo "S-low\n"; break;
        case 'x8': case 'x9': case 'x10': case 'x11': case 'x12': case 'x13': case 'x14': case 'x15':
            echo "S-high\n"; break;
        default: echo "S-miss\n";
    }
}

$n = 0;
try {
    switch (2) {
        case 1: $n++;
        case 2: $n++;
        case 3: $n++;
        default: $n++;
    }
} finally {
    $n += 10;
    echo "finally:$n\n";
}
echo "break:$n\n";

$tmp = tempnam(sys_get_temp_dir(), 'indexed-case-');
file_put_contents($tmp, '<?php return match ("01") { "01" => "included", default => "bad" };');
echo include $tmp, "\n";
unlink($tmp);
echo eval('return match ("1e0") { "1e0" => "evaluated", default => "bad" };'), "\n";
"#;
    REFLECTION_STATIC_PROPERTY_DEFAULTS, "reflection/static_property_defaults.php", r#"<?php
trait DefaultTrait {
    public static $marker = __CLASS__ . '/trait';
}
class ParentDefaults {
    private static $secret = 'parent';
    const EARLY = 'parent';
    public static $inherited = [self::PREFIX . '/path', self::EARLY];
    public const PREFIX = 'base';
}
class ChildDefaults extends ParentDefaults {
    use DefaultTrait;
    public const PREFIX = 'child', EARLY = 'child';
    public static $path = [__DIR__ . '/path', __FILE__ . '/name'];
    public static $late = [DEFAULT_SALT . '-tag'];
    public static ?int $absent;
    public static $implicit;
    public int $ordinary = 42;
}
$late = new ReflectionProperty(ChildDefaults::class, 'late');
var_dump($late->hasDefaultValue());
define('DEFAULT_SALT', 'declared');
$ref =& ChildDefaults::$path;
$ref[1] = 'changed';
ChildDefaults::$absent = 2;
ChildDefaults::$implicit = 3;
ChildDefaults::$marker = 'changed';
ChildDefaults::$inherited[0] = 'changed';
ChildDefaults::$late = ['changed'];
$rc = new ReflectionClass(ChildDefaults::class);
foreach (['path','absent','implicit','marker','inherited','late','ordinary'] as $name) {
    $p = $rc->getProperty($name);
    echo $name, ' ';
    var_dump($p->hasDefaultValue());
    if ($p->hasDefaultValue()) {
        var_dump($p->getDefaultValue());
    }
}
$all = $rc->getDefaultProperties();
ksort($all);
var_dump($all);
$all['path'][1] = 'other';
var_dump($rc->getDefaultProperties()['path'], $ref, ChildDefaults::$inherited);

define('STATIC_DEFAULT', 2);
class ConvertedDefault {
    public static float $amount = STATIC_DEFAULT;
}
$converted = new ReflectionClass(ConvertedDefault::class);
var_dump($converted->getStaticProperties(), $converted->getDefaultProperties());
class WrongDefault {
    public static string $value = STATIC_DEFAULT;
}
try {
    (new ReflectionClass(WrongDefault::class))->getDefaultProperties();
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
"#;
    SESSION_OWNED_SNAPSHOT_OPTIONS, "session/owned_snapshot_options.php", r#"<?php
class SnapshotSessionHandler implements SessionHandlerInterface {
    public static array $writes = [];
    public function open(string $path, string $name): bool { return true; }
    public function close(): bool { return true; }
    public function read(string $id): string|false { return ''; }
    public function write(string $id, string $data): bool { self::$writes[]=$data; return true; }
    public function destroy(string $id): bool { return true; }
    public function gc(int $max_lifetime): int|false { return 0; }
}
session_set_save_handler(new SnapshotSessionHandler, true);
session_id('snapshot-case-41');
$started=session_start(['use_cookies'=>0,'cache_limiter'=>'']);
class SnapshotSessionValue {
    public static int $calls = 0;
    public function __serialize(): array { ++self::$calls; return ['value'=>3]; }
}
$_SESSION=['first'=>1,'nested'=>['value'=>2],'last'=>'tail','object'=>new SnapshotSessionValue];
$encoded=session_encode();
session_write_close();
echo (int)$started, ':', $encoded, ':', count(SnapshotSessionHandler::$writes), ':', SnapshotSessionValue::$calls, "\n";
"#;
    STREAMS_INCLUDE_REALPATH_CACHE, "streams/include_realpath_cache.php", r#"<?php
$dir = sys_get_temp_dir().'/phprs-c-'.uniqid();
mkdir($dir);
$dir = realpath($dir);
$file = $dir . '/f.php';
$alias = $dir . '/a.php';
file_put_contents($file, '<?php return 17;');
symlink($file, $alias);
try {
    clearstatcache(true);
    var_dump(include_once $alias);
    $entries = realpath_cache_get();
    var_dump(isset($entries[$dir]), isset($entries[$file]), isset($entries[$alias]));
    var_dump(($entries[$alias]['realpath'] ?? null) === $file);
    var_dump(include_once $file);
    $size = realpath_cache_size();
    clearstatcache(true, $alias);
    var_dump($size > realpath_cache_size());
    var_dump(isset(realpath_cache_get()[$alias]));
    var_dump(require_once $alias);
    var_dump(isset(realpath_cache_get()[$alias]));
    var_dump($size === realpath_cache_size());
    clearstatcache(true);
    var_dump(@include_once ($dir . '/missing.php'));
    var_dump(isset(realpath_cache_get()[$dir . '/missing.php']));
} finally {
    unlink($alias);
    unlink($file);
    rmdir($dir);
}

$dir = sys_get_temp_dir().'/phprs-path-'.uniqid();
mkdir($dir);
$dir = realpath($dir);
mkdir("$dir/vendor");
mkdir("$dir/vendor/composer");
mkdir("$dir/src");
mkdir("$dir/src/nested");
file_put_contents("$dir/src/first.php", '<?php return 31;');
file_put_contents("$dir/src/second.php", '<?php return 32;');
symlink('src/nested', "$dir/link");
symlink('../second.php', "$dir/src/nested/alias.php");
try {
    clearstatcache(true);
    $src = "$dir/vendor/composer/../../src";
    var_dump(require_once "$src/first.php");
    var_dump(require_once "$src/second.php");
    $keys = realpath_cache_get();
    var_dump(($keys[$src]['realpath'] ?? null) === "$dir/src", isset($keys["$dir/src"]));
    var_dump(isset($keys["$dir/vendor/composer"]), isset($keys["$dir/vendor/composer/.."]));
    clearstatcache(true, $src);
    var_dump(isset(realpath_cache_get()[$src]), isset(realpath_cache_get()["$src/first.php"]));
    var_dump(include_once "$dir/link/../first.php");
    var_dump(include_once "$dir/link/alias.php");
    $keys = realpath_cache_get();
    var_dump(($keys["$dir/link"]['realpath'] ?? null) === "$dir/src/nested");
    var_dump(($keys["$dir/link/../second.php"]['realpath'] ?? null) === "$dir/src/second.php");
    var_dump(realpath("$dir/src/first.php/."), realpath("$dir/src/first.php/.."));
} finally {
    unlink("$dir/link");
    unlink("$dir/src/nested/alias.php");
    unlink("$dir/src/first.php");
    unlink("$dir/src/second.php");
    rmdir("$dir/src/nested");
    rmdir("$dir/src");
    rmdir("$dir/vendor/composer");
    rmdir("$dir/vendor");
    rmdir($dir);
}
"#;
    STRINGS_HTML_ESCAPE_DISPATCH, "strings/html_escape_dispatch.php", r#"<?php
// The optimized call and the regular decoder must agree, including diagnostics.
$fn = 'htmlspecialchars';
foreach (['', 'x', 'PRODUCT #12', "a\0b\x0b", "a<>&\"'b", "café & 中文 😀",
          "&amp; &bogus; &#x41; &apos;", "a\xc3(b", "\xe2\x82"] as $s) {
    foreach ([ENT_HTML401, ENT_HTML5, ENT_XHTML, ENT_XML1] as $doc) {
        foreach ([ENT_NOQUOTES, ENT_COMPAT, ENT_QUOTES | ENT_SUBSTITUTE,
                  ENT_QUOTES | ENT_IGNORE, ENT_QUOTES | ENT_DISALLOWED] as $bits) {
            $flags = $doc | $bits;
            foreach ([true, false] as $double) {
                $a = htmlspecialchars($s, $flags, 'UTF-8', $double);
                $b = $fn($s, $flags, 'uTf-8', $double);
                $c = htmlspecialchars(flags: $flags, string: $s, double_encode: $double);
                if ($a !== $b || $a !== $c) echo "dispatch mismatch\n";
                echo bin2hex($a), "\n";
            }
        }
    }
}
set_error_handler(function ($severity, $message) {
    echo $severity, " ", $message, "\n";
    return true;
});
foreach (["", "ok&"] as $input) {
    var_dump(htmlspecialchars($input, ENT_QUOTES, 'unknown'),
             htmlentities($input, ENT_QUOTES, 'unknown'),
             htmlspecialchars($input, ENT_QUOTES, "UTF-8\0suffix"));
}
ini_set('default_charset', 'ISO-8859-1');
foreach ([null, "", "ISO-8859-1", "UTF-8", "\0UTF-8"] as $enc) {
    echo bin2hex(htmlspecialchars("\xe9<", ENT_QUOTES | ENT_SUBSTITUTE, $enc)), "\n";
}
restore_error_handler();
$s = str_repeat("ab", 6);
$out = htmlspecialchars($s);
debug_zval_dump($out);
$out[0] = '!';
var_dump($s, $out);
ini_set('default_charset', 'UTF-8');
$tests = [
    '&', '&&', '&z34; &X39; &#39; &amp;&lt;&quot;&apos;',
    '&nbsp; &copy; &NotEqualTilde; &#x1f600; &#99999999;',
    '&bad&copy;&#xZZ;&amp; &Aacute; &#0;&#13;&#xD800;',
    'a&#' . str_repeat('0', 100) . '34;b&missing',
    str_repeat('&', 127) . '&amp;',
];
foreach ([ENT_HTML401, ENT_XHTML, ENT_XML1, ENT_HTML5] as $doc) {
    foreach ([ENT_NOQUOTES, ENT_COMPAT, ENT_QUOTES] as $bits) {
        foreach ($tests as $text) {
            $flags = $doc | $bits;
            echo bin2hex(htmlspecialchars_decode($text, $flags)), ' ',
                 bin2hex(html_entity_decode($text, $flags, 'UTF-8')), ' ',
                 bin2hex(htmlspecialchars($text, $flags, 'UTF-8', false)), "\n";
        }
    }
}
var_dump(html_entity_decode('plain', ENT_QUOTES, 'unknown'));
// XHTML has a different apostrophe representation in the full entity table.
foreach ([ENT_HTML401, ENT_XML1, ENT_XHTML, ENT_HTML5] as $doc) {
    $flags = $doc | ENT_QUOTES;
    var_dump(htmlentities("'", $flags), htmlspecialchars("'", $flags),
             get_html_translation_table(HTML_ENTITIES, $flags)["'"]);
}
ini_set('html_errors', '1');
set_error_handler(function ($level, $message) { echo $level, " ", $message, "\n"; });
htmlspecialchars('ok', ENT_QUOTES, '<unknown>');
restore_error_handler();
"#;
    GENERAL_FUNCTIONS_PHPINFO_STREAMS, "general_functions/phpinfo_streams.php", r#"<?php
ob_start();
$result = phpinfo();
$info = ob_get_clean();

$transports = function_exists('stream_get_transports') ? stream_get_transports() : [];
var_dump(
    $result,
    str_contains($info, "\nRegistered PHP Streams => " . implode(', ', stream_get_wrappers()) . "\n"),
    str_contains($info, "\nRegistered Stream Socket Transports => " . ($transports ? implode(', ', $transports) : 'none registered') . "\n"),
    str_contains($info, "\nRegistered Stream Filters => " . implode(', ', stream_get_filters()) . "\n"),
);
"#;
    STREAMS_BASIC, "streams/basic.php", r#"<?php
$p = __DIR__ . "/basic_tmp.txt";
$f = fopen($p, "w+");
var_dump(fwrite($f, "hello\nworld\0!"));
var_dump(ftell($f));
var_dump(rewind($f));
var_dump(fread($f, 6));
var_dump(fgets($f));
var_dump(feof($f));
var_dump(fgets($f));
var_dump(feof($f));
var_dump(fread($f, 4));
var_dump(fseek($f, 0));
var_dump(feof($f));
var_dump(fgetc($f), fgetc($f));
var_dump(fgets($f, 3));
var_dump(fwrite($f, "AB", 1));
rewind($f);
var_dump(fread($f, 100));
var_dump(fclose($f));
var_dump(get_resource_type($f), is_resource($f), get_debug_type($f));
try { fread($f, 5); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
var_dump(fopen(__DIR__ . "/no_such_stream_file", "r"));
"#;
    EXEC_TIMEOUT_RESET, "exec/timeout_reset.php", r#"<?php
set_time_limit(1);
ini_set('max_execution_time', '3');
$end = hrtime(true) + 1_200_000_000;
while (hrtime(true) < $end) {
}
echo ini_get('max_execution_time'), " seconds\n";
"#;
    EXEC_TIMEOUT_DISABLED, "exec/timeout_disabled.php", r#"<?php
// max_execution_time: set_time_limit(0) means unlimited and also resets the
// clock, so a script that outlives its old deadline still finishes
// (main.c:OnUpdateTimeout).
set_time_limit(1);
$t = microtime(true);
while (microtime(true) - $t < 0.2);
set_time_limit(0);
var_dump(ini_get('max_execution_time'));
$t = microtime(true);
while (microtime(true) - $t < 1.5);
echo "survived\n";
"#;
}

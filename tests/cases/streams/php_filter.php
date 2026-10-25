<?php
// php://filter/.../resource=... (php_fopen_wrapper.c:330): the resource is
// opened with the same mode and context, then each read=/write=/bare segment
// names filters to append. The outer open makes wrapper_type "PHP".
$f = fopen('php://filter/string.toupper/resource=data:,hello', 'r');
var_dump(fread($f, 100));
$m = stream_get_meta_data($f);
var_dump($m['wrapper_type'], $m['stream_type'], $m['mode'], $m['uri']);
fclose($f);

// a write chain only sees writes, and the mode picks the chains of a bare name
$g = fopen('php://filter/write=string.rot13/resource=php://memory', 'w+');
var_dump(fwrite($g, "abc"));
rewind($g);
var_dump(fread($g, 100));
fclose($g);

$h = fopen('php://filter/read=string.toupper/resource=php://memory', 'w+');
fwrite($h, "abc");
rewind($h);
var_dump(fread($h, 100));
fclose($h);

// a "|" list runs left to right, and a filter name is url-decoded
var_dump(file_get_contents('php://filter/read=string.toupper|string.rot13/resource=data:,hello'));
var_dump(file_get_contents('php://filter/string.toupper/resource=data:,a%20b'));

// the context reaches the resource wrapper
class Ctx
{
    public $context;

    public function stream_open($p, $m, $o, &$op): bool
    {
        var_dump(stream_context_get_options($this->context)['ctx']['k']);
        return true;
    }

    public function stream_read($n): string
    {
        return '';
    }

    public function stream_eof(): bool
    {
        return true;
    }
}

stream_wrapper_register('ctxw', 'Ctx');
$c = stream_context_create(['ctx' => ['k' => 'v']]);
$x = fopen('ctxw://x', 'r', false, $c);
fclose($x);
$x = fopen('php://filter/resource=ctxw://x', 'r', false, $c);
fclose($x);

// a user filter attached through the URL gets the stream in $this->stream
class Up extends php_user_filter
{
    public function filter($in, $out, &$consumed, $closing): int
    {
        echo get_resource_type($this->stream), "\n";
        while ($b = stream_bucket_make_writeable($in)) {
            $consumed += $b->datalen;
            $b->data = strtoupper($b->data);
            stream_bucket_append($out, $b);
        }
        return PSFS_PASS_ON;
    }
}

stream_filter_register('upf', 'Up');
$u = fopen('php://filter/upf/resource=data:,yo', 'r');
var_dump(fread($u, 10));
fclose($u);

try {
    fopen('php://filter/string.toupper', 'r');
} catch (Throwable $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}

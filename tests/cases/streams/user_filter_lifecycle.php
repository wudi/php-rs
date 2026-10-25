<?php
// php_user_filter call sequence: the closing flush, `$this->stream`
// (user_filters.c:126) and onClose() at both fclose and shutdown
// (streams.c:469, zend_list.c:66).
class probe extends php_user_filter
{
    public function onCreate(): bool
    {
        echo "onCreate\n";
        return true;
    }

    public function filter($in, $out, &$consumed, bool $closing): int
    {
        $n = 0;
        while ($b = stream_bucket_make_writeable($in)) {
            printf("filter closing=%s data=%s stream=%s\n", var_export($closing, true),
                var_export($b->data, true), get_debug_type($this->stream));
            $consumed += $b->datalen;
            stream_bucket_append($out, $b);
            $n++;
        }
        if (!$n) {
            printf("filter closing=%s empty stream=%s\n", var_export($closing, true),
                get_debug_type($this->stream));
        }
        return PSFS_PASS_ON;
    }

    public function onClose(): void
    {
        printf("onClose stream=%s\n", get_debug_type($this->stream));
    }
}
stream_filter_register('probe', 'probe');

$s = fopen('php://memory', 'r+');
stream_filter_append($s, 'probe');
fwrite($s, 'data');
rewind($s);
echo fread($s, 100), "\n";
// fclose flushes the write chain while the stream is still usable
fclose($s);

// the resource-list destructor frees the rest at shutdown, detached
$t = fopen('php://memory', 'r+');
stream_filter_append($t, 'probe');
fwrite($t, 'tail');
echo "end\n";

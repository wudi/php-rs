<?php
// Read-chain flushing (streams.c:553): the round whose raw read returned
// nothing still runs the chain, php://temp reads greedily so a short chunk
// sets eof, and feof() inside the callback reads the stream's eof state.
class probe extends php_user_filter
{
    private int $n = 0;

    public function filter($in, $out, &$consumed, bool $closing): int
    {
        $this->n++;
        $len = 0;
        while ($b = stream_bucket_make_writeable($in)) {
            $len += $b->datalen;
            $consumed += $b->datalen;
            stream_bucket_append($out, $b);
        }
        printf("#%d len=%d closing=%s feof=%s\n", $this->n, $len,
            $closing ? 'true' : 'false', feof($this->stream) ? 'true' : 'false');
        return PSFS_PASS_ON;
    }
}
stream_filter_register('probe', 'probe');

foreach (['php://memory', 'php://temp'] as $url) {
    foreach ([100, 8300] as $size) {
        echo "$url $size\n";
        $s = fopen($url, 'r+b');
        fwrite($s, str_repeat('a', $size));
        fseek($s, 0, SEEK_SET);
        stream_filter_append($s, 'probe', STREAM_FILTER_READ);
        var_dump(strlen(stream_get_contents($s)));
        fclose($s);
    }
}

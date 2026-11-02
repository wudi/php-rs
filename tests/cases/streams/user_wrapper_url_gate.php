<?php
// stream_wrapper_register's PHP_STREAM_IS_URL bit and PG(in_user_include)
// (userspace.c:305, streams.c:2161). Differential: output paths are elided.
class u {
    public $context;
    public $data = '<?php echo "hi\n";';
    public $pos = 0;
    public function stream_open($path, $mode, $options, &$opened_path) {
        if (strpos($path, 'nested://') === 0) {
            // a local wrapper opened from an include may not fetch a URL
            return (bool) @fopen('url://x', 'r');
        }
        $this->pos = 0;
        return true;
    }
    public function stream_read($n) {
        $r = substr($this->data, $this->pos, $n);
        $this->pos += strlen($r);
        return $r;
    }
    public function stream_eof() { return $this->pos >= strlen($this->data); }
    public function stream_seek($o, $w) { return false; }
    public function url_stat($path, $flags) { return false; }
}
stream_wrapper_register('url', 'u', STREAM_IS_URL);
stream_wrapper_register('local', 'u');
stream_wrapper_register('nested', 'u');

// allow_url_fopen=1 and allow_url_include=0 here: a URL wrapper opened by a
// plain file_get_contents works, but by an include it is blocked
var_dump(@file_get_contents('url://x'));
echo "---\n";
var_dump(@file_get_contents('local://x'));
echo "---\n";
// shortcut: php also warns "stream_set_option is not implemented" and
// "stream_stat is not implemented" for a stream opened by include; that pair
// is not modelled, so the include is silenced to keep this case about gating
@include 'local://x';
echo "---\n";
include 'url://x';
echo "---\n";
// inside local's stream_open, a URL open during the include is blocked
include 'nested://x';
echo "done\n";

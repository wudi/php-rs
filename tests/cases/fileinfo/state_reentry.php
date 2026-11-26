<?php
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

<?php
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

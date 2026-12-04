--TEST--
Ev data remains readable while the retiring job configuration is cleaned up
--EXTENSIONS--
ev
--FILE--
<?php
final class JobConfiguration {
    public WeakReference $owner;

    public function __construct(private string $label, private bool $replacing) {}

    public function __destruct() {
        $owner = $this->owner->get();
        printf("%s old=%d isset=%d empty=%d active=%s\n", $this->label,
            $owner?->data === $this, isset($owner->data), empty($owner->data),
            $owner instanceof EvTimer ? (string) (int) $owner->is_active : '-');
        if ($this->replacing) {
            printf("vars=%d cast=%d\n", get_object_vars($owner)['data'] === $this, ((array) $owner)['data'] === $this);
        }
    }
}

foreach (['loop', 'timer'] as $kind) {
    foreach ([true, false] as $replace) {
        $data = new JobConfiguration($kind . ($replace ? ' replace' : ' teardown'), $replace);
        $owner = $kind === 'loop'
            ? new EvLoop(data: $data)
            : new EvTimer(60, 0, static function (): void {}, $data);
        $data->owner = WeakReference::create($owner);
        unset($data);
        if ($replace) {
            $owner->data = 'new';
            var_dump($owner->data);
        }
        unset($owner);
    }
}

final class ReactorReload {
    public WeakReference $loop;

    public function __destruct() {
        $loop = $this->loop->get();
        var_dump($loop->data === $this);
        $loop->__construct(data: 'reloaded');
    }
}

$data = new ReactorReload();
$loop = new EvLoop(data: $data);
$data->loop = WeakReference::create($loop);
unset($data);
$loop->data = 'replaced';
var_dump($loop->data);
?>
--EXPECT--
loop replace old=1 isset=1 empty=0 active=-
vars=1 cast=1
string(3) "new"
loop teardown old=1 isset=1 empty=0 active=-
timer replace old=1 isset=1 empty=0 active=1
vars=1 cast=1
string(3) "new"
timer teardown old=1 isset=1 empty=0 active=0
bool(true)
string(8) "reloaded"

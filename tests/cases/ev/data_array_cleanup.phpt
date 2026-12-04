--TEST--
Ev array data remains readable while retiring elements are cleaned up
--EXTENSIONS--
ev
--FILE--
<?php
final class PacketCleanup {
    public WeakReference $owner;

    public function __construct(
        private string $label,
        private ?Closure $action = null,
    ) {}

    public function __destruct() {
        $owner = $this->owner->get();
        $data = $owner?->data;
        echo "dtor {$this->label}: isset=", (int) isset($owner->data),
            " empty=", (int) empty($owner->data),
            " type=", get_debug_type($data);
        if (is_array($data)) {
            echo " count=", count($data), " keys=", implode(',', array_keys($data));
            if (array_key_exists('packet', $data)) {
                echo " self=", (int) ($data['packet'] === $this);
            }
            if (array_key_exists('label', $data)) {
                echo " label=", $data['label'];
            }
            if (array_key_exists('meta', $data)) {
                echo " meta=", $data['meta']->x;
            }
            if (array_key_exists('nested', $data) && is_array($data['nested'])) {
                echo " nested_self=", (int) (($data['nested']['inner'] ?? null) === $this),
                    " nested_tail=", ($data['nested']['tail'] ?? 'none');
            }
        }
        echo "\n";
        if ($this->action !== null) {
            ($this->action)($owner, $this);
        }
    }
}

foreach (['loop', 'timer'] as $kind) {
    foreach ([true, false] as $replace) {
        $meta = (object) ['x' => 42];
        $cleanup = new PacketCleanup($kind . ($replace ? ' replace' : ' teardown'));
        $owner = $kind === 'loop'
            ? new EvLoop(data: ['packet' => $cleanup, 'label' => 'queued', 'meta' => $meta])
            : new EvTimer(60, 0, static function (): void {}, ['packet' => $cleanup, 'label' => 'queued', 'meta' => $meta]);
        $cleanup->owner = WeakReference::create($owner);
        unset($cleanup, $meta);
        if ($replace) {
            $owner->data = 'new';
            var_dump($owner->data);
        }
        unset($owner);
    }
}

$cleanup = new PacketCleanup('after-scalar');
$owner = new EvLoop(data: ['label' => 'first', 'packet' => $cleanup]);
$cleanup->owner = WeakReference::create($owner);
unset($cleanup, $owner);

$cleanup = new PacketCleanup('nested');
$owner = new EvLoop(data: ['nested' => ['inner' => $cleanup, 'tail' => 'ok'], 'label' => 'outer']);
$cleanup->owner = WeakReference::create($owner);
unset($cleanup, $owner);

$second = new PacketCleanup('after-reload');
$first = new PacketCleanup('reload', static function ($owner): void {
    $owner->__construct(data: 'reloaded');
});
$owner = new EvLoop(data: ['packet' => $first, 'next' => $second]);
$first->owner = WeakReference::create($owner);
$second->owner = WeakReference::create($owner);
unset($first, $second);
$owner->data = 'replaced';
var_dump($owner->data);
unset($owner);

$cleanup = new PacketCleanup('vars', static function ($owner, $self): void {
    $vars = get_object_vars($owner);
    $cast = (array) $owner;
    printf("vars=%d cast=%d\n", $vars['data']['packet'] === $self, $cast['data']['packet'] === $self);
});
$owner = new EvLoop(data: ['packet' => $cleanup, 'label' => 'queued']);
$cleanup->owner = WeakReference::create($owner);
unset($cleanup);
$owner->data = 'next';
unset($owner);

$cleanup = new PacketCleanup('shared');
$shared = ['packet' => $cleanup, 'label' => 'kept'];
$owner = new EvLoop(data: $shared);
$cleanup->owner = WeakReference::create($owner);
unset($cleanup);
$owner->data = 'replaced';
echo "after replace owner=", $owner->data, "\n";
unset($owner);
echo "after unset owner\n";
unset($shared);
echo "after unset shared\n";
?>
--EXPECT--
dtor loop replace: isset=1 empty=0 type=array count=3 keys=packet,label,meta self=1 label=queued meta=42
string(3) "new"
dtor loop teardown: isset=1 empty=0 type=array count=3 keys=packet,label,meta self=1 label=queued meta=42
dtor timer replace: isset=1 empty=0 type=array count=3 keys=packet,label,meta self=1 label=queued meta=42
string(3) "new"
dtor timer teardown: isset=1 empty=0 type=array count=3 keys=packet,label,meta self=1 label=queued meta=42
dtor after-scalar: isset=1 empty=0 type=array count=2 keys=label,packet self=1 label=first
dtor nested: isset=1 empty=0 type=array count=2 keys=nested,label label=outer nested_self=1 nested_tail=ok
dtor reload: isset=1 empty=0 type=array count=2 keys=packet,next self=1
dtor after-reload: isset=1 empty=0 type=string
string(8) "reloaded"
dtor vars: isset=1 empty=0 type=array count=2 keys=packet,label self=1 label=queued
vars=1 cast=1
after replace owner=replaced
after unset owner
dtor shared: isset=0 empty=1 type=null
after unset shared

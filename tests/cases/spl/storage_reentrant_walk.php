<?php
// Re-entrant additions are visible because SPL_SAFE_HASH_FOREACH_PTR reads nNumUsed dynamically.
class ReentrantStorage extends SplObjectStorage {
    public static int $calls = 0;
    public static int $limit = 0;
    public static int $additions = 0;
    public static array $seen = [];
    public static bool $throw = false;
    public static ?object $thrownAdded = null;

    public function getHash($object): string {
        global $victim;
        self::$calls++;
        if (self::$calls <= self::$limit) {
            for ($i = 0; $i < self::$additions; $i++) {
                $added = new stdClass();
                $victim[$added] = null;
                if (count(self::$seen) < 3) {
                    self::$seen[] = count($victim) . ':' . ($victim->offsetExists($added) ? '1' : '0');
                }
            }
        }
        if (self::$throw) {
            $added = new stdClass();
            $victim[$added] = null;
            self::$thrownAdded = $added;
            throw new RuntimeException('reentrant getHash');
        }
        return spl_object_hash($object);
    }
}

function run_case(int $initial, int $additions, int $limit): void {
    global $victim;
    $victim = new SplObjectStorage();
    $other = new ReentrantStorage();
    for ($i = 0; $i < $initial; $i++) {
        $object = new stdClass();
        $victim[$object] = null;
        $other[$object] = null;
    }
    ReentrantStorage::$calls = 0;
    ReentrantStorage::$additions = $additions;
    ReentrantStorage::$limit = $limit;
    ReentrantStorage::$seen = [];
    $result = $victim->removeAllExcept($other);
    echo "$initial/$additions/$limit ", $result, ' ', count($victim), ' ', ReentrantStorage::$calls,
        ' ', implode(',', ReentrantStorage::$seen), "\n";
}

run_case(1, 8, 8);
run_case(2, 8, 8);
run_case(3, 8, 8);
run_case(8, 1, 8);
run_case(16, 2, 8);
run_case(32, 3, 8);

$victim = new SplObjectStorage();
$other = new ReentrantStorage();
$original = new stdClass();
$victim[$original] = null;
$other[$original] = null;
ReentrantStorage::$calls = 0;
ReentrantStorage::$additions = 0;
ReentrantStorage::$limit = 0;
ReentrantStorage::$seen = [];
ReentrantStorage::$throw = true;
ReentrantStorage::$thrownAdded = null;
try {
    $victim->removeAllExcept($other);
} catch (RuntimeException $exception) {
    $order = [];
    foreach ($victim as $object) {
        $order[] = $object === $original ? 'original' : ($object === ReentrantStorage::$thrownAdded ? 'added' : 'other');
    }
    echo get_class($exception), ' ', count($victim), ' ',
        $victim->offsetExists(ReentrantStorage::$thrownAdded) ? '1' : '0', ' ', implode(',', $order), "\n";
}

class RemoveAllHashStorage extends SplObjectStorage {
    public array $hashes = [];

    public function getHash($object): string {
        $this->hashes[] = $object->label;
        return parent::getHash($object);
    }
}

$storage = new RemoveAllHashStorage();
$existing = (object) ['label' => 'existing'];
$remaining = (object) ['label' => 'remaining'];
$missing = (object) ['label' => 'missing'];
$storage[$existing] = null;
$storage[$remaining] = null;
$storage->hashes = [];
$targets = new SplObjectStorage();
$targets[$existing] = null;
$targets[$missing] = null;
$storage->removeAll($targets);
echo 'removeAll ', implode(',', $storage->hashes), ' ', count($storage), "\n";
$storage->hashes = [];
$storage->removeAll($storage);
echo 'removeAll self ', implode(',', $storage->hashes), ' ', count($storage), "\n";

<?php
// Alternate cached and late targets after warmup. Static locals keep the
// callee framed, so a miss must use the newly resolved declaration.
class ReceiverBase {
    public function apply($self, int $n) {
        static $hits = 0;
        ++$hits;
        if ($n < 0) throw new LogicException(static::class . ":$hits");
        return [static::class, $this === $self, $hits, $n];
    }
}
class ReceiverChild extends ReceiverBase {}
class ReceiverOther {
    public function apply($self, int $n) {
        static $hits = 0;
        return ['other', $this === $self, ++$hits, $n + 1];
    }
}
function localReceiver($obj, $n) {
    return $obj->apply($obj, $n);
}
class ReceiverHolder {
    public object $item;
}
function temporaryReceiver($holder, $n) {
    $self = $holder->item;
    return $holder->item->apply($self, $n);
}
function pendingReceiver($obj, $n) {
    return $obj->apply($obj, [0, $n][1]);
}
$holder = new ReceiverHolder;
$holder->item = new ReceiverChild;
for ($i = 0; $i < 150; ++$i) {
    localReceiver($holder->item, $i);
    temporaryReceiver($holder, $i);
    pendingReceiver($holder->item, 7);
}
foreach ([new ReceiverOther, new ReceiverChild, new ReceiverBase] as $obj) {
    $holder->item = $obj;
    var_dump(localReceiver($obj, 8), temporaryReceiver($holder, 9), pendingReceiver($obj, 7));
}
try {
    pendingReceiver($holder->item, -1);
} catch (LogicException $e) {
    echo $e->getMessage(), '/', $e->getTrace()[1]['function'], "\n";
}
var_dump(localReceiver($holder->item, 10));

class OwnedReceiver {
    public static int $released = 0;
    public function read($n) {
        static $calls = 0;
        ++$calls;
        if ($n < 0) throw new Exception("failed:$calls");
        return $calls;
    }
    public function __destruct() { ++self::$released; }
}
function ownedReceiver($n) {
    return (new OwnedReceiver)->read($n);
}
for ($i = 0; $i < 150; ++$i) $count = ownedReceiver($i);
try {
    ownedReceiver(-1);
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
var_dump($count, OwnedReceiver::$released);

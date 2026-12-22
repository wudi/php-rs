<?php
function pair($first, $second) {
    return [$first, $second];
}

function callPair($first, $fail) {
    if (!$fail) {
        $second = 'defined';
    }
    set_error_handler(function ($severity, $message) {
        echo $message, "\n";
        echo implode(' ', pair('nested', 'handler')), "\n";
        return true;
    });
    try {
        return pair($first, $second);
    } finally {
        restore_error_handler();
    }
}

class AdjacentSendReceiver {
    public function update($first, &$second) {
        $second .= ' updated';
        return [$first, $second];
    }
}

function callMethod($receiver, $first, $second) {
    return [$receiver->update($first, $second), $second];
}

$receiver = new AdjacentSendReceiver;
var_dump(callPair('first', false), callPair('first', true), callPair('first', false));
var_dump(callMethod($receiver, 'first', 'second'), callMethod($receiver, 'again', 'last'));

class PropertySendReceiver {
    public $value = 10;
    public $tail = 20;

    public function deliver($callback, $id) {
        return $callback($id + 1, $id, $this->value, $this->tail, $id);
    }

    public function __get($name) {
        echo "read $name\n";
        throw new LogicException('missing argument');
    }
}

$sender = new PropertySendReceiver();
$read = static fn($a, $b, $c, $d, $e) => [$a, $b, $c, $d, $e];
$change = static function ($a, $b, &$c, $d, $e) {
    $c += $a - $b;
    return func_get_args();
};
for ($i = 0; $i < 160; ++$i) {
    $last = $sender->deliver($read, $i);
}
var_dump($last, $sender->deliver($change, 160), $sender->value);
unset($sender->tail);
try {
    $sender->deliver($read, 161);
} catch (LogicException $e) {
    echo $e->getMessage(), "\n";
}
$sender->tail = 21;
var_dump($sender->deliver($read, 162));

<?php
// Vary arity at a single hot call site. The arguments beyond each listener's
// declared parameters must survive a side exit without overwriting locals.
function dispatchListeners($callbacks, $id, $name, $event) {
    foreach ($callbacks as $callback) {
        $callback($id, $name, $event);
    }
}
function listenerArgs() {
    echo json_encode(debug_backtrace(0, 2)[1]['args']), "\n";
}
$listeners = [
    static function () {
        static $i = 0;
        if (++$i === 101) listenerArgs();
    },
    static function ($id) {
        $next = $id + 1;
        if ($next === 101) listenerArgs();
    },
    static function ($id, $name) {
        if ($id === 100) listenerArgs();
    },
    static function ($id, $name, $event) {
        if ($id === 100) listenerArgs();
    },
    static function ($id, $name, $event, $default = 19) {
        if ($id === 100) {
            listenerArgs();
            echo $default, "\n";
        }
    },
];
for ($i = 0; $i < 140; ++$i) {
    dispatchListeners($listeners, $i, 'arg' . ($i % 11), (object) ['id' => $i]);
}

class BaseArity {}
class Arity extends BaseArity {
    public function inspect($item = null, $optional = 10) {
        return [func_num_args(), $item instanceof self, $item instanceof parent, $item instanceof static];
    }
}
class DerivedArity extends Arity {}
function arities($receiver, $item) {
    return [$receiver->inspect(), $receiver->inspect($item), $receiver->inspect($item, 0, 42)];
}
$receiver = new DerivedArity();
for ($i = 0; $i < 300; ++$i) arities($receiver, $receiver);
foreach ([new BaseArity(), new Arity(), $receiver, null] as $item) {
    var_dump(arities($receiver, $item), $receiver->inspect(optional: 3));
}

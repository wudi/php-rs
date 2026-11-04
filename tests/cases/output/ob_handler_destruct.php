<?php
// freeing the running handler's callback drops its last reference, so the
// destructor runs before the lock-error fatal (gh20352)
class Handler {
    public function __destruct() {
        echo "[destruct]\n";
        for ($i = 0; $i < 2; $i++) {
            var_dump(ob_start(static function () {}));
        }
    }
    public function __invoke($x) {
        ob_start('foo');
        return $x;
    }
}
ob_start(new Handler, 1);
echo "trigger";

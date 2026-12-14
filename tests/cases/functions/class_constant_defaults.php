<?php
class InitialBase {
    public const START = 4;
    private const SECRET = 'hidden';
}
class InitialValues extends InitialBase {
    private const STEP = 3;
    public const TEXT = '2';
    public const OPTIONAL = null;
    public const LAZY = LATER_VALUE;
    #[Deprecated('old default')]
    public const OLD = 'old';
    public function read(int $first = self::STEP, int $second = parent::START) {
        var_dump($first, $second, func_num_args(), func_get_args());
    }
    public function convert(int $n = self::TEXT, ?string $option = self::OPTIONAL) {
        var_dump($n, $option);
    }
    public function lazy($n = self::LAZY) { var_dump($n); }
    public function old($value = self::OLD) { var_dump($value); }
    public function secret($value = parent::SECRET) { var_dump($value); }
    public function reader() { return static fn($n = self::STEP) => $n; }
}
class InitialChild extends InitialValues { public const STEP = 9; }
class ReboundValues { private const STEP = 17; }
define('LATER_VALUE', 12);
$input = new InitialChild;
$read = $input->reader();
$rebound = $read->bindTo(null, ReboundValues::class);
set_error_handler(function ($level, $message) { echo "$message\n"; });
for ($i = 0; $i < 3; ++$i) {
    $input->read();
    $input->read(7);
    $input->read(second: 10);
    $input->read(1, 2);
    $input->lazy();
    $input->old();
    foreach (['secret', 'convert'] as $method) {
        try { $input->$method(); } catch (Throwable $e) { echo $e->getMessage(), "\n"; }
    }
    var_dump($read(), $rebound(), $read(11));
}
restore_error_handler();
class InterruptedDefault {
    #[Deprecated] public const OLD = 34;
    #[Deprecated] public const ITEMS = [8];
    function get($v = self::OLD, $items = self::ITEMS) {
        $items[] = $v;
        var_dump($items);
    }
}
$object = new InterruptedDefault;
set_error_handler(function ($level, $message) { throw new Exception($message); });
try { $object->get(); } catch (Exception $e) { echo "caught ", $e->getMessage(), "\n"; }
restore_error_handler();
set_error_handler(function ($level, $message) { echo "notice $message\n"; });
$object->get();
$object->get();
restore_error_handler();

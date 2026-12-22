<?php
function plain() { return 7; }
function typed(): int { return 7; }
class Box {
    function constant() { return 7; }
    function typed(): int { return 7; }
    static function staticTyped(): int { return 7; }
}
$obj = new Box;
$fn = fn() => 7;
$static = static fn() => 7;
$named = 'plain';
$sum = 0;
$start = hrtime(true);
switch ($argv[1]) {
    case 'plain':       for ($i = 0; $i < 180000; ++$i) $sum += plain(); break;
    case 'named':       for ($i = 0; $i < 180000; ++$i) $sum += $named(); break;
    case 'typed':       for ($i = 0; $i < 180000; ++$i) $sum += typed(); break;
    case 'local':       for ($i = 0; $i < 180000; ++$i) $sum += $obj->constant(); break;
    case 'typedLocal':  for ($i = 0; $i < 180000; ++$i) $sum += $obj->typed(); break;
    case 'typedStatic': for ($i = 0; $i < 180000; ++$i) $sum += Box::staticTyped(); break;
    case 'temp':        for ($i = 0; $i < 180000; ++$i) $sum += (new Box)->constant(); break;
    case 'closure':     for ($i = 0; $i < 180000; ++$i) $sum += $fn(); break;
    case 'static':      for ($i = 0; $i < 180000; ++$i) $sum += $static(); break;
    default: throw new InvalidArgumentException($argv[1]);
}
$elapsed = hrtime(true) - $start;
if ($sum !== 1260000) throw new LogicException("bad sum");
echo $sum, ' ', $elapsed / 180000, "\n";

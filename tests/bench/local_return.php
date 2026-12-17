<?php
function relay($v) { return $v; }
function checked(array $v): array { return $v; }
function fresh($id) { $value = [$id]; return $value; }
function aliased(&$v) { return $v; }
$input = [7];
$string = str_repeat('x', 31);
$sum = 0;
$n = 180000;
$start = hrtime(true);
switch ($argv[1]) {
    case 'array':
        for ($i = 0; $i < $n; ++$i) { $v = relay($input); $sum += $v[0]; }
        break;
    case 'checked':
        for ($i = 0; $i < $n; ++$i) { $v = checked($input); $sum += $v[0]; }
        break;
    case 'fresh':
        for ($i = 0; $i < $n; ++$i) { $v = fresh(7); $sum += $v[0]; }
        break;
    case 'alias':
        for ($i = 0; $i < $n; ++$i) { $v = aliased($input); $sum += $v[0]; }
        break;
    case 'string':
        for ($i = 0; $i < $n; ++$i) { $v = relay($string); $sum += strlen($v); }
        break;
    case 'scalar':
        for ($i = 0; $i < $n; ++$i) { $v = relay(7); $sum += $v; }
        break;
    default:
        throw new InvalidArgumentException($argv[1]);
}
$elapsed = hrtime(true) - $start;
if ($sum !== $n * ($argv[1] === 'string' ? 31 : 7)) throw new LogicException("bad sum");
echo $sum, ' ', $elapsed / $n, "\n";

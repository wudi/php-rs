<?php
// iters: 200000
interface TypedToken {}
final class TypedRow implements TypedToken {
    public function __construct(public int $value) {}
    public array $items = ['key' => 1];
    public function lookup(string $key): int { return $this->items[$key] ?? -1; }
    public function has(string $key): bool { return isset($this->items[$key]); }
    private function nextValue(int $v): int { return $v + 1; }
    public function sumValues(int $n): int {
        $total = 0;
        for ($i = 0; $i < $n; ++$i) $total += $this->nextValue($i);
        return $total;
    }
    public function same(): self { return $this; }
    public function change(int $value): static { $this->value = $value; return $this; }
    public function update(int $value): void { $this->value = $value; }
    public function identity(): TypedToken { return $this; }
    public function isOne(): bool { return $this->value === 1; }
    public function read(): int { return $this->value; }
    public function write(int $value): TypedToken {
        $this->value = $value;
        return $this;
    }
}
function typedScalar(int $i): int { return $i; }
function typedMany(int $i, string $s, bool $test, array $a): int { return $i; }
function typedUnion(TypedToken|int $v): TypedToken|int { return $v; }
function typedToken(TypedToken $v): TypedToken { return $v; }
function typedNullable(?TypedToken $v): ?TypedToken { return $v; }
function typedDefault(int $a, int $b = 1): int { return $a + $b; }
function measureTypedCalls($mode, $n) {
    $row = new TypedRow(1);
    $s = 'value';
    $a = [2];
    $null = null;
    $total = 0;
    $expected = intdiv($n * ($n - 1), 2);
    $start = hrtime(true);
    switch ($mode) {
        case 'scalar':
            for ($i = 0; $i < $n; ++$i) $total += typedScalar($i);
            break;
        case 'many':
            for ($i = 0; $i < $n; ++$i) $total += typedMany($i, $s, true, $a);
            break;
        case 'union':
            for ($i = 0; $i < $n; ++$i) $total += typedUnion($i);
            break;
        case 'object':
            $expected = $n;
            for ($i = 0; $i < $n; ++$i) $total += typedToken($row) === $row;
            break;
        case 'nullable':
            $expected = $n;
            for ($i = 0; $i < $n; ++$i) $total += typedNullable($null) === null;
            break;
        case 'default':
            $expected += $n;
            for ($i = 0; $i < $n; ++$i) $total += typedDefault($i);
            break;
        case 'read':
            $expected = $n;
            for ($i = 0; $i < $n; ++$i) $total += $row->read();
            break;
        case 'identity':
            $expected = $n;
            for ($i = 0; $i < $n; ++$i) $total += $row->identity() === $row;
            break;
        case 'implicit':
            $expected += $n;
            $total = $row->sumValues($n);
            break;
        case 'self':
            $expected = $n;
            for ($i = 0; $i < $n; ++$i) $total += $row->same() === $row;
            break;
        case 'static':
            for ($i = 0; $i < $n; ++$i) $total += $row->change($i)->value;
            break;
        case 'setter':
            for ($i = 0; $i < $n; ++$i) {
                $row->update($i);
                $total += $row->value;
            }
            break;
        case 'lookup':
            $expected = $n;
            for ($i = 0; $i < $n; ++$i) $total += $row->lookup('key');
            break;
        case 'isset':
            $expected = $n;
            for ($i = 0; $i < $n; ++$i) $total += $row->has('key');
            break;
        case 'compare':
            $expected = $n;
            for ($i = 0; $i < $n; ++$i) $total += $row->isOne();
            break;
        case 'write':
            for ($i = 0; $i < $n; ++$i) $total += $row->write($i)->value;
            break;
        default:
            throw new InvalidArgumentException($mode);
    }
    $elapsed = hrtime(true) - $start;
    if ($total !== $expected) throw new LogicException("Unexpected sum $total");
    return $elapsed / $n;
}
$mode = $argv[1] ?? 'scalar';
measureTypedCalls($mode, 400);
echo measureTypedCalls($mode, 200000), "\n";

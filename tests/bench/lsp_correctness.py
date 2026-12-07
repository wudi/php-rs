#!/usr/bin/env python3
"""Compare completion, references, and diagnostics against PHP source expectations."""
import argparse
import asyncio
import json
import re
import tempfile
from pathlib import Path
from urllib.parse import unquote, urlparse

from lsp import benchmark_server, command_identity
from lsp_frameworks import position, position_at, request


DECLARATIONS = """<?php
namespace Correctness;
class Base {
    private function probePrivate(): void {}
    protected function probeProtected(): void {}
    public function probePublic(): void {}
    public static string $probeStatic = '';
    public string $probeInstance = '';
}
class Child extends Base {
    public function check(): void { $this->probePublic(); }
}
function uniqueProbe(): void {}
"""

VALUE_PROJECTION = r"""<?php
namespace ValueProjection;
class Item { function probeItem(): void {} }
class Codes {
    public const MAP = ['one' => 1, 'two' => 2];
}
enum State: string {
    case Ready = 'ready';
    case Done = 'done';
}
/** @param value-of<Codes::MAP> $code */
function code(int $code): void {}
/** @param value-of<State> $state */
function state(string $state): void {}
code(1);
code(3); // error
state('done');
state('invalid'); // error
/** @return value-of<Codes::MAP> */
function invalidCode(): int { return 3; } // return error
/** @return value-of<State> */
function invalidState(): string { return 'invalid'; } // return error

/** @return value-of<array{item: Item}> */
function shape(): object { return new Item(); }
/** @return value-of<iterable<int, Item>> */
function elements(): object { return new Item(); }
/**
 * @template T
 * @param T $items
 * @return value-of<T>
 */
function first($items): object { return $items[0]; }
$fromShape = shape();
$fromShape->probeItem();
$fromIterable = elements();
$fromIterable->probeItem();
$fromTemplate = first([new Item()]);
$fromTemplate->probeItem();
"""

ALIAS_TYPES = r"""<?php
namespace AliasValues;
class Initial { function probeInitial(): void {} }
class Changed { function probeChanged(): void {} }
use AliasValues\Initial as SelectedValue;
/**
 * @phpstan-type Value SelectedValue
 * @phpstan-type Payload array{
 *   entry: Value,
 *   code: int,
 * }
 * @psalm-type Values = list<Value>
 * @psalm-type Visitor = callable(
 *   SelectedValue $value
 * ): void
 * @phpstan-type Rewriter callable(SelectedValue $item, int $depth=): SelectedValue
 * @phpstan-type Unnamed callable(SelectedValue): SelectedValue
 */
class Schema {}
"""

ALIAS_FORWARDER = r"""<?php
namespace AliasBridge;
use AliasValues\Schema as Source;
/**
 * @phpstan-import-type Payload from Source as Record
 * @psalm-import-type Values from Source
 * @psalm-import-type Visitor from Source as Reader
 * @phpstan-import-type Rewriter from Source
 * @phpstan-import-type Unnamed from Source
 */
class Aliases {}
"""

ALIAS_CALLABLE_INVOCATION = r"""<?php
namespace AliasInvocation;
use AliasBridge\Aliases as Source;
use AliasValues\Changed as SelectedValue;
/**
 * @phpstan-import-type Rewriter from Source
 * @phpstan-import-type Unnamed from Source
 */
class Caller {
    /** @param Rewriter $callback */
    function invoke(callable $callback, $value): void {
        $result = $callback($value);
        $result->probeInitial();
        $callback(new \stdClass()); // error
        $callback(); // error
        $callback(other: $value); // error
        $callback(item: $value);
        $callback(item: $value, depth: 'bad'); // error
    }

    function local(callable $input, $value): void {
        /** @var Rewriter $local */
        $local = $input;
        $localResult = $local(item: $value, depth: 2);
        $localResult->probeInitial();
    }

    /** @param Unnamed $callback */
    function acceptsName(callable $callback, $value): void {
        $callback(undocumented: $value);
    }
}
"""

CALLBACK_COMPATIBILITY = r"""<?php
namespace CallbackContract;
use AliasValues\Changed;
use AliasBridge\Aliases as Source;
/** @phpstan-import-type Rewriter from Source */
class Consumer {
    /** @param Rewriter $callback */
    public function map(callable $callback): void {}
}
class Callbacks {
    public function wrong(Changed $item): \stdClass { return new \stdClass(); }
    public function __invoke(Changed $item): \stdClass { return new \stdClass(); }
}
function wrong(Changed $item): \stdClass { return new \stdClass(); }

function test(Consumer $consumer, bool $choice, callable $opaque): void {
    $consumer->map(fn (\stdClass $item): Changed => new Changed()); // error
    $consumer->map(fn (Changed $item, int $depth): Changed => $item); // error
    $consumer->map(fn (Changed &$item): Changed => $item); // error
    $consumer->map(fn (Changed $item): \stdClass => new \stdClass()); // error
    $consumer->map(fn ($item) => new \stdClass()); // error
    $consumer->map(wrong(...)); // error
    $consumer->map('CallbackContract\wrong'); // error
    $callbacks = new Callbacks();
    $consumer->map([$callbacks, 'wrong']); // error
    $consumer->map($callbacks); // error
    $consumer->map(fn (object $item, int $depth = 1): Changed => new Changed());
    $consumer->map($choice ? wrong(...) : fn (Changed $item): Changed => $item);
    $consumer->map($opaque);
}

/** @param callable(Changed): Changed $callback */
function direct(callable $callback): void {}
direct(fn (Changed $item): int => 1); // error

class Installer {
    /** @param callable(Changed): Changed $callback */
    function __construct(callable $callback) {}
}
new Installer(fn (Changed $item): int => 1); // error

/** @param (callable(Changed): Changed)|array $callback */
function optionalShape(callable|array $callback): void {}
optionalShape([new Callbacks(), 'wrong']);
"""

ALIAS_RETURN_DIAGNOSTICS = r"""<?php
namespace AliasReturnClient;
use AliasBridge\Aliases as Source;
use AliasValues\Changed;
use AliasValues\Initial;
/**
 * @phpstan-import-type Record from Source
 * @psalm-import-type Values from Source as Items
 * @phpstan-type Item Record['entry']
 * @phpstan-type MaybeItem array{item?: Item}
 * @phpstan-type Cycle Cycle
 */
class Factory {
    /** @return Record */
    function row(): array { return ['entry' => new Initial(), 'code' => 1]; } // error
    /** @psalm-return Items */
    function items(): array { return [new Initial()]; } // error
    /** @return Item */
    function item(): object { return new Initial(); } // error
    /** @return Item */
    function dynamic($value) { return $value; }
    /** @return Record */
    function valid(): array { return ['entry' => new Changed(), 'code' => 1]; }
    /** @return MaybeItem */
    function optional(): array { return []; }
    /** @return MaybeItem */
    function presentOptional(): array { return ['item' => new Initial()]; } // error
    /** @return Cycle */
    function unresolved(): array { return ['unknown']; }
    /** @return Record */
    function incompatibleAnnotation(): int { return 1; }
    /** @return Record */
    function nativeError(): array { return 1; } // error
    function closure() {
        return fn /** @return Record */ (): array => ['entry' => new Initial(), 'code' => 1]; // error
    }
}
"""

ALIAS_CONSUMER = r"""<?php
namespace AliasClient;
use AliasBridge\Aliases as Source;
use AliasValues\Changed as SelectedValue;
/**
 * @phpstan-import-type Record from Source as Entry
 * @psalm-import-type Values from Source as Entries
 * @phpstan-type ListOfEntries array<int, Entry>
 * @phpstan-type Active Entry['entry']
 * @psalm-import-type Reader from Source
 * @phpstan-type Mapper callable(Active): Output
 * @phpstan-type CycleA CycleB
 * @phpstan-type CycleB CycleA
 */
class Repository {
    /** @var Entry */
    public array $data;
    /** @return ListOfEntries */
    public function rows(): array { throw new \RuntimeException(); }
    /** @psalm-return Entries */
    public function values(): array { throw new \RuntimeException(); }
    /** @return CycleA */
    public function cyclic(): \AliasValues\Initial { return new \AliasValues\Initial(); }
    /** @param Entries $values */
    public function consume(array $values): void {}
    /** @param callable(Entry): void $callback */
    public function visit(callable $callback): void {}
    /** @param Reader|null $callback */
    public function read(?callable $callback): void {}
    /**
     * @template Output
     * @param Mapper $callback
     * @return list<Output>
     */
    public function map(callable $callback): array { return []; }

    /** @phpstan-param ?Entry $row */
    public function inspect(?array $row): void {
        if ($row === null) { return; }
        $paramItem = $row['entry'];
        $paramItem->probeInitial();
        /** @var Active $localItem */
        $localItem = null;
        $localItem->probeInitial();
        /** @var CycleA $fallbackItem */
        $fallbackItem = new \AliasValues\Initial();
        $fallbackItem->probeInitial();
    }

    /** @param Active ...$items */
    public function many(...$items): void {
        $variadicItem = $items[0];
        $variadicItem->probeInitial();
    }

    /** @param Active $nativeItem */
    public function retainsNative(\AliasValues\Changed $nativeItem): void {
        $nativeItem->probeChanged();
    }
}
/** @return string[] */
function stringValues(): array { return ['wrong']; }
$repo = new Repository();
$repo->rows()[0]['entry']->probeInitial();
$propertyItem = $repo->data['entry'];
$propertyItem->probeInitial();
$psalmItem = $repo->values()[0];
$psalmItem->probeInitial();
$repo->cyclic()->probeInitial();
$repo->consume(stringValues()); // error
$repo->consume($repo->values());
$repo->visit(function ($row) {
    $callbackItem = $row['entry'];
    $callbackItem->probeInitial();
});
$repo->read(callback: function ($readItem) {
    $readItem->probeInitial();
});
$aliasMapped = $repo->map(fn ($value) => $value)[0];
$aliasMapped->probeInitial();
$editedItem = $repo->rows()[0]['entry'];
$editedItem->probeInitial();
"""

CALLS = """<?php
namespace Correctness;
$base = new Base();
$base->probePublic();
Base::$probeStatic;
uniqueProbe();
"""

BUILTIN_CALLS = """<?php
array_map(callback: null, array: []);
new DateTime(datetime: 'now');
DateTime::createFromFormat(format: 'Y', datetime: '2026');
"""

REFERENCES = """<?php
namespace Correctness;
use function Correctness\\uniqueProbe as useProbe;
useProbe();
namespace Other;
function uniqueProbe(): void {}
uniqueProbe();
"""

DIAGNOSTICS = """<?php
namespace Correctness;
use DateTimeImmutable as Date;
new Date();
new DefinitelyMissingLspProbe();
"""

TRAITS = """<?php
namespace Correctness;
trait Original {
    public function probeHidden(): void {}
    private function probeOpened(): void {}
    public function probeFamily(): void {}
}
trait Intermediate {
    use Original {
        probeHidden as private;
        probeOpened as public;
        probeFamily as protected;
        probeFamily as probePublicCopy;
    }
}
class Composed {
    use Intermediate { probeFamily as probeFamilyCopy; }
    public function own(): void { $this->probeHidden(); }
}
class Inherited extends Composed {
    public function inherited(): void { $this->probeFamily(); }
}
$outside = new Inherited();
$outside->probeOpened();
"""

STATIC_CONTEXT = """<?php
namespace Correctness;
class CallableReceiver {
    public function probeInstance(): string { return 'instance'; }
    public static function probeStatic(): string { return 'static'; }
    public string $value { get => self::probeInstance(); }
    public function instanceEntry(): void {
        self::probeInstance();
        CallableReceiver::probeInstance();
        (static fn() => self::probeStatic())();
    }
    public static function staticEntry(): void {
        self::probeStatic();
    }
}
CallableReceiver::probeStatic();
$value = new CallableReceiver();
$value::probeStatic();
$value->probeStatic();
"""

STATIC_DIAGNOSTICS = """<?php
final class DiagnosticReceiver {
    public function instance(): void {}
    public function allowed(): void { self::instance(); }
    public static function wrong(): void {
        self::instance(); // error
        $callback = self::instance(...); // error
        $this->instance(); // error
        $fallback = $this ?? null; // error
        isset($this->property); // error
        @$this->property; // error
        isset($this);
        empty($this);
        @$this;
        isset($this, $this->property);
        if (isset($this)) { $this->instance(); }
        $bindable = fn() => $this->instance();
    }
}
DiagnosticReceiver::instance(); // error
"""

ARGUMENT_DIAGNOSTICS = """<?php
namespace Correctness;
function pair(int $first, int $second = 2): int { return $first + $second; }
function gather(int ...$items): int { return count($items); }
final class Entry {
    public function __construct(public int $id) {}
    public static function read(int $key): int { return $key; }
}
pair(); // error
pair(second: 3); // error
pair(1, first: 2); // error
pair(first: 1, unknown: 3); // error
new Entry(); // error
Entry::read(); // error
\\strlen('x', 1); // error
pair(...[]); // error
pair(...['first' => 1], first: 2); // error
function valid(array $items): void {
    pair(1, 2, 3);
    pair(first: 1);
    pair(...$items);
    pair(...[1], second: 3);
    gather(1, items: 2, extra: 3);
}
"""

CONTAINER_DECLARATIONS = """<?php
namespace ContainerProbe;
/** @param array<int> $values */
function ints(array $values): void {}
/** @param int[] $values */
function shortInts(array $values): void {}
/** @param array<int, string> $values */
function indexedStrings(array $values): void {}
/** @param array<array<int>> $values */
function nestedInts(array $values): void {}
/** @param iterable<int, string> $values */
function iterableStrings(iterable $values): void {}
/** @param array<int>|null $values */
function nullableInts(?array $values): void {}
/** @return array<string> */
function declaredStrings(): array { return []; }
/**
 * @template T
 * @param array<int, T> $values
 * @param T $fallback
 */
function firstOr(array $values, mixed $fallback): mixed { return $values[0] ?? $fallback; }
"""

CONTAINER_DIAGNOSTICS = r"""<?php
namespace ContainerProbe;
/**
 * @param array<string, string> $named
 * @param array<int, string> $indexed
 * @param array<array<string>> $nested
 * @param array<array<int>> $nestedGood
 * @param \ArrayIterator<int, int> $iterator
 * @param \ArrayIterator<int, string> $iteratorGood
 * @param array<int|string> $overlap
 * @param array<string>|array<false> $wrong
 * @param array{label?: string} $optional
 */
function calls(array $named, array $indexed, array $nested, array $nestedGood,
    \ArrayIterator $iterator, \ArrayIterator $iteratorGood, array $overlap, array $wrong,
    array $optional, array $untyped): void {
    ints(declaredStrings()); // error
    shortInts($indexed); // error
    indexedStrings(values: $named); // error
    nestedInts($nested); // error
    iterableStrings($iterator); // error
    nullableInts($indexed); // error
    ints($wrong); // error
    firstOr($named, 'fallback'); // error
    indexedStrings($indexed);
    nestedInts($nestedGood);
    iterableStrings($iteratorGood);
    iterableStrings($indexed);
    ints($overlap);
    ints($optional);
    ints($untyped);
    ints([]);
    firstOr($indexed, 'fallback');
    nullableInts(null);
}
"""

RETURN_CONTRACT_DIAGNOSTICS = r"""<?php
namespace ContainerProbe;
/** @return array<int> */
function badLiteral(): array {
    return ['wrong']; // error
}
/** @phpstan-return array<int, string> */
function badKey(): array {
    return ['name' => 'value']; // error
}
/** @psalm-return array<array<int>> */
function badNested(): array {
    return [[false]]; // error
}
/** @return int[] */
function badInferred() {
    return declaredStrings(); // error
}
class Item {}
class Unrelated {}
class Inventory {
    /** @return array<self> */
    public function badMember(): array {
        return [new Unrelated()]; // error
    }
    /** @return array<self> */
    public function goodMember(): array {
        return [$this];
    }
}
$arrow = fn /** @return array<int> */ (): array => ['wrong']; // error
$closure = function /** @return iterable<int> */ (): iterable {
    return ['wrong']; // error
};
/** @return array<int> */
function uncertain(array $values): array {
    return $values;
}
/** @return array<int> */
function acceptsEmpty(): array {
    return [];
}
/** @return array<int> */
function invalidNative(): array {
    return 5; // error
}
/** @return array<int> */
function generatorBody(): iterable {
    yield 1;
    return 'metadata';
}
"""

CALLABLE_DIAGNOSTICS = """<?php
declare(strict_types=1);
final class Formatter {
    public function format(string $message): string { return $message; }
    public static function seed(?int &$value): void { $value = 1; }
}
$closure = function (int $number, string $label = 'item'): string { return $label . $number; };
$alias = $closure;
$alias(); // error
$alias(number: 'wrong'); // error
$alias(number: 2, incorrect: 'x'); // error
$alias(2, label: 'ok');
(fn (int $number): int => $number)(); // error
$instance = new Formatter();
$format = $instance->format(...);
$format(2); // error
$seed = Formatter::seed(...);
$seed($output);
echo $output;
function takeNumber(int $value): void {}
function tryCallback(bool $flag, int|string $numberOrLabel): void {
    $same = $flag ? takeNumber(...) : fn (int $value) => $value;
    $same(...[]); // error
    $same($numberOrLabel);
    $different = $flag ? takeNumber(...) : fn (string $label) => $label;
    $different(value: []); // error
    $different(value: 2);
    $different(label: 'ok');
}
"""

MIDDLE_RECOVERY = """<?php
namespace Recovery;
$unfinished = strlen('🧪'
class Later {
    public function probeRecovered(): int { return 1; }
}
function read(Later $value) { return $value->probeRecovered(); }
"""

CLOSURE_RETURN_TYPES = """<?php
final class ReturnedItem {
    public function probeReadable(): int { return 1; }
}
final class OverriddenItem {
    public function probeOverridden(): int { return 0; }
}
final class ItemFactory {
    public function make(): ReturnedItem { return new ReturnedItem(); }
}
/**
 * @template T
 * @param callable():T $callback
 * @return T
 */
function callbackTransform(callable $callback) { return $callback(); }
/** @implements IteratorAggregate<string, ReturnedItem> */
final class ReturnedItems implements IteratorAggregate {
    public function getIterator(): Traversable {
        yield 'item' => new ReturnedItem();
    }
}
/**
 * @template T
 * @param callable(ReturnedItems):T $callback
 * @return T
 */
function inspectItems(callable $callback) { return $callback(new ReturnedItems()); }
/**
 * @template T
 * @param callable(list<array{item:ReturnedItem}>):T $callback
 * @return T
 */
function inspectRows(callable $callback) { return $callback([['item' => new ReturnedItem()]]); }
"""

CLOSURE_RETURNS = """<?php
$choose = fn ($ignored, $value) => $value;
$alias = $choose;
$selected = $alias(value: new ReturnedItem(), ignored: null);
echo $selected->probeReadable();
echo $alias(...['value' => new ReturnedItem(), 'ignored' => null])->probeReadable();
echo (fn ($value) => $value)(new ReturnedItem())->probeReadable();
$defaulted = function ($value = new ReturnedItem()) { return $value; };
echo $defaulted()->probeReadable();
$variadic = fn (...$values) => $values['selected'];
echo $variadic(selected: new ReturnedItem())->probeReadable();
$build = fn ($factory) => $factory->make();
echo $build(new ItemFactory())->probeReadable();
$saved = new ReturnedItem();
$capturedArrow = fn () => $saved;
$capturedClosure = function () use ($saved) { return $saved; };
$saved = new ItemFactory();
echo $capturedArrow()->probeReadable();
echo $capturedClosure()->probeReadable();
class CapturingOwner {
    public function make(): ReturnedItem { return new ReturnedItem(); }
    public function run(): void {
        $bound = fn () => $this->make();
        echo $bound()->probeReadable();
        echo callbackTransform(fn () => $this->make())->probeReadable();
        echo callbackTransform(function () { return $this->make(); })->probeReadable();
    }
}
(new CapturingOwner())->run();
$protected = function ($item) {
    try {
        return new OverriddenItem();
    } finally {
        return $item;
    }
};
echo $protected(new ReturnedItem())->probeReadable();
$handled = callbackTransform(function () {
    try {
        throw new RuntimeException();
    } catch (RuntimeException $error) {
        return new ReturnedItem();
    } finally {
        $cleanup = null;
    }
});
echo $handled->probeReadable();
$pending = function ($item) {
    try {
        return $item;
    } finally {
        $item = new OverriddenItem();
    }
};
echo $pending(new ReturnedItem())->probeReadable();
$overrideUnknown = function ($factory, $item) {
    try {
        return $factory();
    } finally {
        return $item;
    }
};
echo $overrideUnknown(fn () => new OverriddenItem(), new ReturnedItem())->probeReadable();
$loopSelect = function ($item, bool $match) {
    while ($match) {
        return $item;
    }
    return new ReturnedItem();
};
echo $loopSelect(new ReturnedItem(), true)->probeReadable();
$doSelect = callbackTransform(function () {
    do {
        $item = new ReturnedItem();
    } while (false);
    return $item;
});
echo $doSelect->probeReadable();
$forSelect = function ($item, bool $match) {
    for ($i = 0; $i < 3; $i++) {
        if ($match) { return $item; }
    }
    return $item;
};
echo $forSelect(new ReturnedItem(), false)->probeReadable();
$firstEntry = function ($items) {
    foreach ($items as $entry) {
        return $entry;
    }
    return new ReturnedItem();
};
echo $firstEntry(['item' => new ReturnedItem()])->probeReadable();
$selectedEntry = inspectItems(function ($items) {
    foreach ($items as $entry) {
        return $entry;
    }
    return new ReturnedItem();
});
echo $selectedEntry->probeReadable();
$afterLiteral = function ($initial) {
    foreach ([$initial] as $entry) {
        $saved = $entry;
    }
    return $saved;
};
echo $afterLiteral(new ReturnedItem())->probeReadable();
$afterEmpty = function ($item) {
    foreach ([] as $entry) { echo 'unreachable'; }
    return $item;
};
echo $afterEmpty(new ReturnedItem())->probeReadable();
$breakValue = function ($item) {
    while (true) {
        $result = $item;
        break;
        return new OverriddenItem();
    }
    return $result;
};
echo $breakValue(new ReturnedItem())->probeReadable();
$continueValue = callbackTransform(function () {
    do {
        try { continue; }
        finally { $item = new ReturnedItem(); }
    } while (false);
    return $item;
});
echo $continueValue->probeReadable();
$nestedJump = function ($item) {
    for (;;) {
        foreach ([$item] as $entry) {
            break 2;
        }
        return new OverriddenItem();
    }
    return $entry;
};
echo $nestedJump(new ReturnedItem())->probeReadable();
$overriddenJump = callbackTransform(function () {
    while (true) {
        try { break; }
        finally { return new ReturnedItem(); }
    }
    return new OverriddenItem();
});
echo $overriddenJump->probeReadable();
$tuple = function ($input) {
    foreach ([[null, $input]] as list(, $item)) { break; }
    return $item;
};
echo $tuple(new ReturnedItem())->probeReadable();
$nestedPattern = function ($input) {
    foreach ([['data' => [null, $input]]] as ['data' => [, $item]]) {
        return $item;
    }
};
echo $nestedPattern(new ReturnedItem())->probeReadable();
$genericPattern = inspectRows(function ($rows) {
    foreach ($rows as ['item' => $item]) { return $item; }
    return new ReturnedItem();
});
echo $genericPattern->probeReadable();
$assignmentPattern = function ($entry) {
    ['data' => [, $item]] = $entry;
    return $item;
};
echo $assignmentPattern(['data' => [null, new ReturnedItem()]])->probeReadable();
$dynamicPattern = function ($entry, $key) {
    [$key => $item] = $entry;
    return $item;
};
echo $dynamicPattern(['item' => new ReturnedItem(), 'other' => new OverriddenItem()], 'item')->probeReadable();
$orderedPattern = function ($value) {
    $key = 'other';
    ['key' => $key, $key => $item] = ['key' => 'item', 'item' => $value, 'other' => new OverriddenItem()];
    return $item;
};
echo $orderedPattern(new ReturnedItem())->probeReadable();
$foreachDynamic = function ($value) {
    foreach ([['key' => 'item', 'item' => $value, 'other' => new OverriddenItem()]] as ['key' => $key, $key => $item]) {
        return $item;
    }
};
echo $foreachDynamic(new ReturnedItem())->probeReadable();
$choicePattern = function ($value, bool $choose) {
    [($choose ? 'one' : 'two') => $item] = ['one' => $value, 'two' => $value];
    return $item;
};
echo $choicePattern(new ReturnedItem(), true)->probeReadable();
$switchCallback = callbackTransform(function () {
    switch (2) {
        case 1: return new OverriddenItem();
        default: $item = new ReturnedItem();
        case 3: break;
    }
    return $item;
});
echo $switchCallback->probeReadable();
"""


CALLBACK_TRY_DIAGNOSTICS = """<?php
function requireReturnedItem(ReturnedItem $item): void {}
function requireOverriddenItem(OverriddenItem $item): void {}
$produce = function () {
    try {
        return new OverriddenItem();
    } finally {
        return new ReturnedItem();
    }
};
requireReturnedItem($produce());
requireOverriddenItem($produce()); // error
$fromLoop = function ($item) {
    for (; true;) { return $item; }
};
requireReturnedItem($fromLoop(new ReturnedItem()));
requireOverriddenItem($fromLoop(new ReturnedItem())); // error
$foreachKey = inspectItems(function ($items) {
    foreach ($items as $key => $entry) { return $key; }
    return 'empty';
});
requireOverriddenItem($foreachKey); // error
$continued = function ($item) {
    do {
        while (true) { continue 2; }
        return new OverriddenItem();
    } while (false);
    return $item;
};
requireReturnedItem($continued(new ReturnedItem()));
requireOverriddenItem($continued(new ReturnedItem())); // error
$colliding = function ($item) {
    foreach ([[$item]] as $same => [$same]) { return $same; }
};
requireReturnedItem($colliding(new ReturnedItem())); // error
foreach ([[new ReturnedItem()]] as $same => [$same]) {
    requireReturnedItem($same); // error
}
$data = ['key' => 'item', 'item' => new ReturnedItem(), 'other' => new OverriddenItem()];
$old = 'other';
['key' => $old, $old => $selected] = $data;
requireReturnedItem($selected);
requireOverriddenItem($selected); // error
"""


def location_key(uri, span):
    return (uri, *(span[end][axis] for end in ("start", "end") for axis in ("line", "character")))


def span(uri, source, needle, width, within=0):
    start = position(source, needle, within)
    return (uri, start["line"], start["character"], start["line"], start["character"] + width)


def compare(actual, expected, raw):
    return {"missing": sorted(expected - actual), "unexpected": sorted(actual - expected), "raw": raw}


def selected_token(location):
    uri = urlparse(location.get("targetUri", location.get("uri", "")))
    selection = location.get("targetSelectionRange", location.get("range"))
    if uri.scheme != "file" or not selection:
        return ""
    start, end = selection["start"], selection["end"]
    if start["line"] != end["line"]:
        return ""
    try:
        lines = Path(unquote(uri.path)).read_text(encoding="utf-8").split("\n")
        line = lines[start["line"]].encode("utf-16-le")
        return line[2 * start["character"]:2 * end["character"]].decode("utf-16-le")
    except (OSError, IndexError, UnicodeError):
        return ""


async def run(command, root, version=None):
    sources = {"base.php": DECLARATIONS, "calls.php": CALLS,
               "builtin-calls.php": BUILTIN_CALLS,
               "references.php": REFERENCES, "diagnostics.php": DIAGNOSTICS,
               "traits.php": TRAITS, "static-context.php": STATIC_CONTEXT,
               "static-diagnostics.php": STATIC_DIAGNOSTICS,
               "argument-diagnostics.php": ARGUMENT_DIAGNOSTICS,
               "container-declarations.php": CONTAINER_DECLARATIONS,
               "container-diagnostics.php": CONTAINER_DIAGNOSTICS,
               "alias-types.php": ALIAS_TYPES, "alias-forwarder.php": ALIAS_FORWARDER,
               "alias-consumer.php": ALIAS_CONSUMER, "alias-return-diagnostics.php": ALIAS_RETURN_DIAGNOSTICS,
               "alias-callable-invocation.php": ALIAS_CALLABLE_INVOCATION,
               "value-projection.php": VALUE_PROJECTION,
               "callback-compatibility.php": CALLBACK_COMPATIBILITY,
               "return-contract-diagnostics.php": RETURN_CONTRACT_DIAGNOSTICS,
               "callable-diagnostics.php": CALLABLE_DIAGNOSTICS, "middle-recovery.php": MIDDLE_RECOVERY,
               "closure-returns.php": CLOSURE_RETURNS,
               "closure-return-types.php": CLOSURE_RETURN_TYPES,
               "callback-try-diagnostics.php": CALLBACK_TRY_DIAGNOSTICS}
    paths = {name: root / name for name in sources}
    for name, source in sources.items():
        paths[name].write_text(source, encoding="utf-8")

    options = {"diagnostics": {"undefinedClass": True, "undefinedVariable": True, "typeErrors": True}}
    async with benchmark_server(command, root, 30, options=options) as (session, info, *_):
        published = {}
        handle = session.handle

        async def capture(message):
            if message.get("method") == "textDocument/publishDiagnostics":
                params = message["params"]
                published[params["uri"]] = params["diagnostics"]
            await handle(message)

        session.handle = capture
        await asyncio.wait_for(session.wait_index(), 30)

        async def open_file(name):
            await session.notify("textDocument/didOpen", {"textDocument": {
                "uri": paths[name].as_uri(), "languageId": "php", "version": 1, "text": sources[name],
            }})

        async def completion(name, needle, within, expected):
            params = request(paths[name], sources[name], needle, within)
            result = await session.request("textDocument/completion", params)
            items = result.get("items", []) if isinstance(result, dict) else result or []
            labels = {item["label"].removeprefix("$") for item in items}
            return compare({label for label in labels if label.startswith("probe")}, expected, result)

        await open_file("calls.php")
        await open_file("base.php")
        await open_file("traits.php")
        await open_file("static-context.php")
        closure_path = paths["closure-returns.php"]
        declaration = request(paths["closure-return-types.php"], CLOSURE_RETURN_TYPES,
                              "function probeReadable", len("function "))
        caller = request(closure_path, CLOSURE_RETURNS, "$selected->probeReadable", len("$selected->"))
        expected = {
            location_key(closure_path.as_uri(), {
                "start": position_at(CLOSURE_RETURNS, match.start()),
                "end": position_at(CLOSURE_RETURNS, match.end()),
            })
            for match in re.finditer(r"(?<=->)probeReadable", CLOSURE_RETURNS)
        }

        async def closure_references(params):
            result = await session.request("textDocument/references", {
                **params, "context": {"includeDeclaration": False},
            })
            actual = {location_key(item["uri"], item["range"]) for item in result or []}
            return compare(actual, expected, result)

        closed_declaration = await closure_references(declaration)
        closed_caller = await closure_references(caller)
        closed_definition_result = await session.request("textDocument/definition", caller)
        definition_items = (closed_definition_result if isinstance(closed_definition_result, list)
                            else [closed_definition_result] if closed_definition_result else [])
        closed_definition_target = span(paths["closure-return-types.php"].as_uri(), CLOSURE_RETURN_TYPES,
                                        "function probeReadable", len("probeReadable"), len("function "))
        uri, line, start, _, end = closed_definition_target
        actual = {
            location_key(item.get("targetUri", item.get("uri")),
                         item.get("targetSelectionRange", item.get("range")))
            for item in definition_items
        }
        actual = {
            closed_definition_target if item[0] == uri and item[1] == item[3] == line
            and item[2] <= start <= end <= item[4] else item
            for item in actual
        }
        closed_definition = compare(actual, {closed_definition_target}, closed_definition_result)
        named_parameter = await session.request(
            "textDocument/definition",
            request(closure_path, CLOSURE_RETURNS, "value: new ReturnedItem()", 0),
        )
        named_locations = (named_parameter if isinstance(named_parameter, list)
                           else [named_parameter] if named_parameter else [])
        parameter = span(closure_path.as_uri(), CLOSURE_RETURNS, "$value) => $value", len("$value"))
        actual = {
            location_key(item.get("targetUri", item.get("uri")),
                         item.get("targetSelectionRange", item.get("range")))
            for item in named_locations
        }
        named_definition = compare(actual, {parameter}, named_parameter)
        await open_file("closure-return-types.php")
        closed_closure_result_references = await closure_references(declaration)
        await open_file("closure-returns.php")
        checks = {
            "definition_from_closed_caller": closed_definition,
            "definition_from_closed_named_argument": named_definition,
            "references_from_closed_declaration": closed_declaration,
            "references_from_closed_caller": closed_caller,
            "closed_closure_result_references": closed_closure_result_references,
            "outside_object_completion": await completion(
                "calls.php", "->probePublic", len("->probe"), {"probePublic", "probeInstance"}),
            "inside_child_completion": await completion(
                "base.php", "->probePublic", len("->probe"), {"probePublic", "probeProtected", "probeInstance"}),
            "static_property_completion": await completion(
                "calls.php", "::$probeStatic", len("::$probe"), {"probeStatic"}),
            "outside_composed_trait_completion": await completion(
                "traits.php", "$outside->probeOpened", len("$outside->probe"),
                {"probeOpened", "probePublicCopy"}),
            "inside_composed_trait_completion": await completion(
                "traits.php", "$this->probeHidden", len("$this->probe"),
                {"probeHidden", "probeOpened", "probeFamily", "probeFamilyCopy", "probePublicCopy"}),
            "inherited_composed_trait_completion": await completion(
                "traits.php", "$this->probeFamily", len("$this->probe"),
                {"probeOpened", "probeFamily", "probeFamilyCopy", "probePublicCopy"}),
        }
        alias_consumer = "alias-consumer.php"
        projection = "value-projection.php"
        await open_file(projection)
        for name in ("fromShape", "fromIterable", "fromTemplate"):
            needle = f"${name}->probeItem"
            checks[f"value_projection_{name}"] = await completion(
                projection, needle, needle.index("probe") + len("probe"), {"probeItem"})
        alias_call = "$repo->rows()[0]['entry']->probeInitial"
        raw = await session.request("textDocument/definition", request(
            paths[alias_consumer], ALIAS_CONSUMER, alias_call, alias_call.index("probeInitial")))
        locations = raw if isinstance(raw, list) else [raw] if raw else []
        found = {(item.get("targetUri", item.get("uri")), selected_token(item)) for item in locations}
        checks["closed_phpdoc_alias_definition"] = compare(
            found, {(paths["alias-types.php"].as_uri(), "probeInitial")}, raw)
        for binding in ("paramItem", "localItem", "variadicItem", "readItem", "aliasMapped"):
            needle = f"${binding}->probeInitial"
            raw = await session.request("textDocument/definition", request(
                paths[alias_consumer], ALIAS_CONSUMER, needle, needle.index("probeInitial")))
            locations = raw if isinstance(raw, list) else [raw] if raw else []
            found = {(item.get("targetUri", item.get("uri")), selected_token(item)) for item in locations}
            checks[f"closed_phpdoc_alias_{binding}"] = compare(
                found, {(paths["alias-types.php"].as_uri(), "probeInitial")}, raw)
        alias_invocation = "alias-callable-invocation.php"
        for binding in ("result", "localResult"):
            needle = f"${binding}->probeInitial"
            raw = await session.request("textDocument/definition", request(
                paths[alias_invocation], ALIAS_CALLABLE_INVOCATION, needle, needle.index("probeInitial")))
            locations = raw if isinstance(raw, list) else [raw] if raw else []
            found = {(item.get("targetUri", item.get("uri")), selected_token(item)) for item in locations}
            checks[f"closed_documented_callable_{binding}"] = compare(
                found, {(paths["alias-types.php"].as_uri(), "probeInitial")}, raw)
        await open_file(alias_invocation)
        signature = await session.request("textDocument/signatureHelp", request(
            paths[alias_invocation], ALIAS_CALLABLE_INVOCATION, "$callback($value)", len("$callback(")))
        labels = {item["label"] for item in (signature or {}).get("signatures", [])}
        checks["documented_callable_signature"] = compare(
            labels, {r"callable(AliasValues\Initial $item, int $depth=): AliasValues\Initial"}, signature)
        await open_file(alias_consumer)
        for label, needle in (
            ("imported_property", "$propertyItem->probeInitial"),
            ("psalm_renamed_alias", "$psalmItem->probeInitial"),
            ("cyclic_alias_native_fallback", "$repo->cyclic()->probeInitial"),
            ("phpdoc_alias_callback_parameter", "$callbackItem->probeInitial"),
            ("phpdoc_callable_alias_parameter", "$readItem->probeInitial"),
            ("phpdoc_callable_alias_output_template", "$aliasMapped->probeInitial"),
            ("phpdoc_alias_method_parameter", "$paramItem->probeInitial"),
            ("phpdoc_alias_local_assignment", "$localItem->probeInitial"),
            ("phpdoc_alias_variadic_parameter", "$variadicItem->probeInitial"),
            ("phpdoc_alias_cyclic_assignment_fallback", "$fallbackItem->probeInitial"),
        ):
            checks[label] = await completion(
                alias_consumer, needle, needle.index("probe") + len("probe"), {"probeInitial"})
        checks["phpdoc_alias_retains_incompatible_native_parameter"] = await completion(
            alias_consumer, "$nativeItem->probeChanged", len("$nativeItem->probe"), {"probeChanged"})
        await open_file("alias-types.php")
        await session.notify("textDocument/didChange", {
            "textDocument": {"uri": paths["alias-types.php"].as_uri(), "version": 2},
            "contentChanges": [{"text": ALIAS_TYPES.replace(
                r"use AliasValues\Initial as SelectedValue", r"use AliasValues\Changed as SelectedValue")}],
        })
        checks["phpdoc_import_after_unsaved_edit"] = await completion(
            alias_consumer, "$editedItem->probeInitial", len("$editedItem->probe"), {"probeChanged"})
        for binding in ("result", "localResult"):
            needle = f"${binding}->probeInitial"
            checks[f"documented_callable_after_edit_{binding}"] = await completion(
                alias_invocation, needle, needle.index("probe") + len("probe"), {"probeChanged"})
        for binding in ("paramItem", "localItem", "variadicItem", "readItem", "aliasMapped"):
            needle = f"${binding}->probeInitial"
            checks[f"phpdoc_body_alias_after_edit_{binding}"] = await completion(
                alias_consumer, needle, needle.index("probe") + len("probe"), {"probeChanged"})
        needle = "$localItem->probeInitial"
        raw = await session.request("textDocument/hover", request(
            paths[alias_consumer], ALIAS_CONSUMER, needle, 1))
        contents = (raw or {}).get("contents") or {}
        text = contents.get("value", "") if isinstance(contents, dict) else str(contents)
        expected = r"AliasValues\Changed $localItem"
        checks["phpdoc_body_alias_hover_after_edit"] = compare(
            {expected} if expected in text else set(), {expected}, raw)
        for state in ("closed", "open"):
            if state == "open":
                await open_file("builtin-calls.php")
            for call, label in (("array_map", "callback"), ("new DateTime", "datetime"),
                                ("DateTime::createFromFormat", "format")):
                raw = await session.request("textDocument/definition", request(
                    paths["builtin-calls.php"], BUILTIN_CALLS, f"{call}({label}:", len(call) + 1))
                locations = raw if isinstance(raw, list) else [raw] if raw else []
                tokens = {selected_token(location) for location in locations}
                checks[f"{state}_builtin_parameter_{label}"] = compare(tokens, {f"${label}"}, raw)
        for name, needle, expected in (
            ("bound_self", "self::probeInstance();\n", {"probeInstance", "probeStatic"}),
            ("bound_explicit_class", "CallableReceiver::probeInstance", {"probeInstance", "probeStatic"}),
            ("property_hook", "get => self::probeInstance", {"probeInstance", "probeStatic"}),
            ("static_arrow", "static fn() => self::probeStatic", {"probeStatic"}),
            ("static_method", "self::probeStatic();", {"probeStatic"}),
            ("global_static", "CallableReceiver::probeStatic();", {"probeStatic"}),
            ("global_variable_static", "$value::probeStatic", {"probeStatic"}),
            ("object_operator", "$value->probeStatic", {"probeInstance", "probeStatic"}),
        ):
            checks[name] = await completion(
                "static-context.php", needle, needle.index("probe") + len("probe"), expected)

        target = span(paths["closure-return-types.php"].as_uri(), CLOSURE_RETURN_TYPES,
                      "function probeReadable", len("probeReadable"), len("function "))
        for name, needle in (
            ("aliased_named_closure_return", "$selected->probeReadable"),
            ("literal_unpack_closure_return", "'ignored' => null])->probeReadable"),
            ("inline_closure_return", "(new ReturnedItem())->probeReadable"),
            ("default_closure_return", "$defaulted()->probeReadable"),
            ("variadic_closure_return", "$variadic(selected: new ReturnedItem())->probeReadable"),
            ("chained_closure_return", "$build(new ItemFactory())->probeReadable"),
            ("captured_arrow_return", "$capturedArrow()->probeReadable"),
            ("captured_closure_return", "$capturedClosure()->probeReadable"),
            ("bound_closure_return", "$bound()->probeReadable"),
            ("closure_finally_override", "$protected(new ReturnedItem())->probeReadable"),
            ("generic_callback_caught_throw", "$handled->probeReadable"),
            ("closure_finally_preserves_pending_value", "$pending(new ReturnedItem())->probeReadable"),
            ("closure_finally_overrides_an_unknown_return",
             "$overrideUnknown(fn () => new OverriddenItem(), new ReturnedItem())->probeReadable"),
            ("closure_while_return", "$loopSelect(new ReturnedItem(), true)->probeReadable"),
            ("generic_callback_do_while_return", "$doSelect->probeReadable"),
            ("closure_for_return", "$forSelect(new ReturnedItem(), false)->probeReadable"),
            ("closure_foreach_array_entry", "$firstEntry(['item' => new ReturnedItem()])->probeReadable"),
            ("generic_callback_foreach_entry", "$selectedEntry->probeReadable"),
            ("closure_foreach_nonempty_exit", "$afterLiteral(new ReturnedItem())->probeReadable"),
            ("closure_foreach_empty_exit", "$afterEmpty(new ReturnedItem())->probeReadable"),
            ("closure_break_exit", "$breakValue(new ReturnedItem())->probeReadable"),
            ("generic_callback_continue_finally", "$continueValue->probeReadable"),
            ("closure_multilevel_break", "$nestedJump(new ReturnedItem())->probeReadable"),
            ("generic_callback_finally_overrides_break", "$overriddenJump->probeReadable"),
            ("closure_foreach_tuple_pattern", "$tuple(new ReturnedItem())->probeReadable"),
            ("closure_foreach_nested_pattern", "$nestedPattern(new ReturnedItem())->probeReadable"),
            ("generic_callback_foreach_pattern", "$genericPattern->probeReadable"),
            ("closure_assignment_pattern", "$assignmentPattern(['data' => [null, new ReturnedItem()]])->probeReadable"),
            ("closure_dynamic_destructuring_key",
             "$dynamicPattern(['item' => new ReturnedItem(), 'other' => new OverriddenItem()], 'item')->probeReadable"),
            ("closure_sequential_destructuring_key", "$orderedPattern(new ReturnedItem())->probeReadable"),
            ("closure_foreach_dynamic_key", "$foreachDynamic(new ReturnedItem())->probeReadable"),
            ("closure_destructuring_key_choices", "$choicePattern(new ReturnedItem(), true)->probeReadable"),
            ("generic_callback_switch_return", "$switchCallback->probeReadable"),
            ("generic_callback_arrow_this_return", "callbackTransform(fn () => $this->make())->probeReadable"),
            ("generic_callback_closure_this_return", "callbackTransform(function () { return $this->make(); })->probeReadable"),
        ):
            member = needle.index("probeReadable")
            checks[name + "_completion"] = await completion(
                "closure-returns.php", needle, member + len("probe"), {"probeReadable"})
            params = request(closure_path, CLOSURE_RETURNS, needle, member)
            result = await session.request("textDocument/definition", params)
            locations = result if isinstance(result, list) else [result] if result else []
            actual = {
                location_key(item.get("targetUri", item.get("uri")),
                             item.get("targetSelectionRange", item.get("range")))
                for item in locations
            }
            # A Location can cover the whole declaration on the declaration line.
            # A LocationLink normally selects just the identifier.
            uri, line, start, _, end = target
            actual = {
                target if item[0] == uri and item[1] == item[3] == line
                and item[2] <= start <= end <= item[4] else item
                for item in actual
            }
            checks[name + "_definition"] = compare(actual, {target}, result)

        params = request(paths["base.php"], DECLARATIONS, "uniqueProbe()")
        result = await session.request("textDocument/references", {
            **params, "context": {"includeDeclaration": False},
        })
        expected = {
            span(paths["calls.php"].as_uri(), CALLS, "uniqueProbe();", len("uniqueProbe")),
            span(paths["references.php"].as_uri(), REFERENCES,
                 "Correctness\\uniqueProbe as", len("Correctness\\uniqueProbe")),
            span(paths["references.php"].as_uri(), REFERENCES, "useProbe();", len("useProbe")),
        }
        checks["function_references"] = compare(
            {location_key(item["uri"], item["range"]) for item in result or []}, expected, result)

        params = request(paths["traits.php"], TRAITS, "function probeHidden", len("function "))
        result = await session.request("textDocument/references", {
            **params, "context": {"includeDeclaration": False},
        })
        trait_uri = paths["traits.php"].as_uri()
        expected = {
            span(trait_uri, TRAITS, "probeHidden as private", len("probeHidden")),
            span(trait_uri, TRAITS, "->probeHidden", len("probeHidden"), len("->")),
        }
        checks["adapted_trait_method_references"] = compare(
            {location_key(item["uri"], item["range"]) for item in result or []}, expected, result)

        async def diagnostic_items(name):
            uri = paths[name].as_uri()
            if info["capabilities"].get("diagnosticProvider"):
                response = await session.request("textDocument/diagnostic", {"textDocument": {"uri": uri}})
                result = response["items"]
            else:
                async def document_diagnostics():
                    while uri not in published:
                        await capture(await session.receive())
                    return published[uri]

                result = await asyncio.wait_for(document_diagnostics(), 30)
            return result

        async def check_diagnostics(name, expected):
            await open_file(name)
            result = await diagnostic_items(name)
            # The servers can highlight different parts of the same statement.
            actual = [item["range"]["start"]["line"] for item in result]
            report = compare(set(actual), expected, result)
            report["extra_on_expected_line"] = sum(max(0, actual.count(line) - 1) for line in expected)
            return report

        missing_line = position(DIAGNOSTICS, "DefinitelyMissingLspProbe")["line"]
        checks["document_diagnostics"] = await check_diagnostics("diagnostics.php", {missing_line})
        expected = {line for line, text in enumerate(STATIC_DIAGNOSTICS.splitlines()) if text.endswith("// error")}
        checks["static_call_diagnostics"] = await check_diagnostics("static-diagnostics.php", expected)
        expected = {line for line, text in enumerate(ARGUMENT_DIAGNOSTICS.splitlines()) if text.endswith("// error")}
        checks["argument_binding_diagnostics"] = await check_diagnostics("argument-diagnostics.php", expected)
        expected = {line for line, text in enumerate(CONTAINER_DIAGNOSTICS.splitlines()) if text.endswith("// error")}
        checks["container_argument_diagnostics"] = await check_diagnostics("container-diagnostics.php", expected)
        expected = {line for line, line_text in enumerate(ALIAS_CONSUMER.splitlines()) if line_text.endswith("// error")}
        checks["phpdoc_alias_generic_argument"] = await check_diagnostics(alias_consumer, expected)
        expected = {line for line, text in enumerate(ALIAS_CALLABLE_INVOCATION.splitlines()) if text.endswith("// error")}
        checks["documented_callable_arguments"] = await check_diagnostics(alias_invocation, expected)
        expected = {line for line, text in enumerate(VALUE_PROJECTION.splitlines()) if text.endswith("// error")}
        checks["phpdoc_value_projection_domains"] = await check_diagnostics(projection, expected)
        expected = {line for line, text in enumerate(CALLBACK_COMPATIBILITY.splitlines()) if text.endswith("// error")}
        checks["phpdoc_callable_compatibility"] = await check_diagnostics("callback-compatibility.php", expected)
        await session.notify("workspace/didChangeConfiguration", {
            "settings": {**options, "diagnostics": {**options["diagnostics"], "returnTypes": True}},
        })
        expected = {line for line, text in enumerate(RETURN_CONTRACT_DIAGNOSTICS.splitlines()) if text.endswith("// error")}
        checks["documented_return_diagnostics"] = await check_diagnostics("return-contract-diagnostics.php", expected)
        expected = {line for line, text in enumerate(ALIAS_RETURN_DIAGNOSTICS.splitlines()) if text.endswith("// error")}
        checks["phpdoc_alias_return_diagnostics"] = await check_diagnostics("alias-return-diagnostics.php", expected)
        expected = {line for line, text in enumerate(VALUE_PROJECTION.splitlines())
                    if text.endswith(("// error", "// return error"))}
        checks["phpdoc_value_projection_returns"] = await check_diagnostics(projection, expected)
        await session.notify("workspace/didChangeConfiguration", {"settings": options})
        expected = {line for line, text in enumerate(CALLABLE_DIAGNOSTICS.splitlines()) if text.endswith("// error")}
        checks["callable_argument_diagnostics"] = await check_diagnostics("callable-diagnostics.php", expected)

        expected = {line for line, text in enumerate(CALLBACK_TRY_DIAGNOSTICS.splitlines()) if text.endswith("// error")}
        checks["callback_try_diagnostics"] = await check_diagnostics("callback-try-diagnostics.php", expected)

        recovery_name = "middle-recovery.php"
        recovery_path = paths[recovery_name]
        recovery_uri = recovery_path.as_uri()
        await open_file(recovery_name)
        checks["completion_after_unclosed_call"] = await completion(
            recovery_name, "->probeRecovered", len("->probe"), {"probeRecovered"})
        broken = await diagnostic_items(recovery_name)
        syntax_line = position(MIDDLE_RECOVERY, "class Later")["line"]
        checks["syntax_error_during_middle_recovery"] = compare(
            {item["range"]["start"]["line"] for item in broken if item.get("severity") == 1},
            {syntax_line}, broken)
        insertion = position(MIDDLE_RECOVERY, "strlen('🧪'", len("strlen('🧪'"))
        published.pop(recovery_uri, None)
        await session.notify("textDocument/didChange", {
            "textDocument": {"uri": recovery_uri, "version": 2},
            "contentChanges": [{"range": {"start": insertion, "end": insertion}, "text": ");"}],
        })
        syntax = await diagnostic_items(recovery_name)
        checks["syntax_clears_after_repair_edit"] = compare(
            {item["range"]["start"]["line"] for item in syntax if item.get("severity") == 1}, set(), syntax)

        for name, needle, expected in (
            ("aliased_closure_signature", "$alias(2, label: ", {"number", "label"}),
            ("inline_arrow_signature", "=> $number)(", {"number"}),
        ):
            result = await session.request("textDocument/signatureHelp", request(
                paths["callable-diagnostics.php"], CALLABLE_DIAGNOSTICS, needle, len(needle)))
            actual = set()
            for signature in (result or {}).get("signatures", []):
                for param in signature.get("parameters", []):
                    label = param["label"]
                    if isinstance(label, list):
                        label = signature["label"][label[0]:label[1]]
                    if match := re.search(r"\$([A-Za-z_][A-Za-z_0-9]*)", label):
                        actual.add(match[1])
            checks[name] = compare(actual, expected, result)
    return {"command": command, "identity": command_identity(command, version), "checks": checks}


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--command", action="append", required=True)
    parser.add_argument("--command-version", action="append",
                        help="version or build identifier, one per command in command order")
    parser.add_argument("--require-clean", action="store_true",
                        help="exit with status 1 if any measured check reports a difference")
    args = parser.parse_args()
    versions = args.command_version or [None] * len(args.command)
    if len(versions) != len(args.command):
        parser.error("supply one --command-version per command")
    clean = True
    with tempfile.TemporaryDirectory(prefix="php-analyzer-correctness-") as directory:
        for command, version in zip(args.command, versions):
            result = await run(command, Path(directory).resolve(), version)
            print(json.dumps(result), flush=True)
            clean &= all(not (check["missing"] or check["unexpected"] or
                              check.get("extra_on_expected_line")) for check in result["checks"].values())
    return 0 if clean or not args.require_clean else 1


if __name__ == "__main__":
    raise SystemExit(asyncio.run(main()))

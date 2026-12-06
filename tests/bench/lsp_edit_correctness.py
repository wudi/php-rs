#!/usr/bin/env python3
"""Compare LSP edits and navigation against PHP source expectations."""

import argparse
import asyncio
import json
import tempfile
from pathlib import Path

from lsp import RequestError, benchmark_server, command_identity
from lsp_correctness import location_key, span
from lsp_frameworks import position, position_at, request


TEMPLATE = """<script_widget>  literal text  </script_widget>
<style:example>p{color:blue}</style:example>
<p  class = "sample" style = "color:red" >🙂  intact text  </p>
<script>const  units=<?= "12" ?>+1;</script>
<style>.sample{margin:0}</style>
<script type="application/json">{"raw":1}</script>
<textarea><p  class = "raw">same</p></textarea>
<?php $ready=true; echo  $ready; ?>
"""
FORMATTED_TEMPLATE = """<script_widget>  literal text  </script_widget>
<style:example>p{color:blue}</style:example>
<p class="sample" style="color: red;">🙂  intact text  </p>
<script>
const units = <?= "12" ?> + 1;
</script>
<style>
.sample {
    margin: 0;
}
</style>
<script type="application/json">{"raw":1}</script>
<textarea><p  class = "raw">same</p></textarea>
<?php $ready = true; echo $ready; ?>
"""
RANGE_TEMPLATE = (
    "<p  id = 'keep'>🙂</p>\r\n"
    "<style>\r\n.x {\r\n    color:red;\r\n    margin:0;\r\n}\r\n</style>\r\n"
    "<script>\r\nconst  outside='🙂';\r\n"
    "const  selected={value:1};\r\n</script>\r\n"
)

STRUCTURED_PHP = """<?php
interface First {}
interface Second {}
interface Combined extends First,
Second{}
class Runner implements First,
Second{}
if (true &&
true){echo "ready";}
"""
FORMATTED_STRUCTURED_PHP = """<?php

interface First
{
}
interface Second
{
}
interface Combined extends
    First,
    Second
{
}
class Runner implements
    First,
    Second
{
}
if (
    true &&
    true
) {
    echo "ready";
}
"""
RANGE_CONTROL = (
    "<?php\r\nfunction render() {\r\n"
    "    /*🙂*/ if (true &&\r\nfalse) {\r\n"
    "        echo 'unreachable';\r\n    }\r\n}\r\nrender();\r\n"
)
COMPUTED_ECHO_TEMPLATE = (
    '<script>\r\nconst  untouched="🙂";\r\n'
    "const  chosen=<?= (0x10 + 0b10) * 3 ?>+1;\r\n</script>\r\n"
    '<style>\r\n.sample {\r\n    color:<?= (\'r\' . "\\x65d") ?>;\r\n'
    "    margin:0;\r\n}\r\n</style>\r\n"
)
INTERPOLATED_TEMPLATE = (
    '<main id="panel" class="card">🚀</main>\r\n'
    "<style>#pa<?= 'n' ?>el { display: <?= 'gr' ?>iOld; }</style>\r\n"
    '''<p style="color:<?= ('r' . 'ed') ?>;width:1px;">🙂</p>\r\n'''
    "<script>const banner = '🚀'; document.<?= 'query' ?>SelOld('');\r\n"
    "document.getElementById('pa<?= 'n' ?>el');\r\n"
    "document.querySelector('.c<?= 'a' ?>rOld');\r\n</script>\r\n"
)
RENDERED_ATTRIBUTES_TEMPLATE = (
    "<?php $unknown = 'dynamic'; ?>\r\n"
    '''<main id="vi<?= 's' ?>ible" class="ca<?= 'r' ?>d <?= 'first second' ?> <?= $unknown ?>">🚀</main>\r\n'''
    "<style>#visible .card, #hidden .archived, .second, .dynamic { color: blue; }\r\n"
    "#viOld, #hiOld { color: red; }</style>\r\n"
    "<script>document.getElementById('visible'); document.getElementById('hidden');\r\n"
    "document.querySelector('.card'); document.querySelector('.archived');\r\n"
    "document.querySelector('.second'); document.querySelector('.dynamic');\r\n"
    "document.querySelector('.caOld'); document.querySelector('.arOld');</script>\r\n"
)
BOOLEAN_LAYOUT = """<?php

if (
    true &&
    false
    || true
) {
    echo "leading";
}
if (
    true && // keep this comment with the operator
    false
    || true
) {
    echo "trailing";
}
"""
FORMATTED_BOOLEAN_LAYOUT = BOOLEAN_LAYOUT.replace(
    "true &&\n    false", "true\n    && false", 1
).replace("false\n    || true\n) {\n    echo \"trailing\"", "false ||\n    true\n) {\n    echo \"trailing\"")
BOOLEAN_RANGE = BOOLEAN_LAYOUT[:BOOLEAN_LAYOUT.rindex("if (")].replace("\n", "\r\n")

SOURCES = {
    "src/Template.php": TEMPLATE,
    "src/Selected.php": RANGE_TEMPLATE,
    "src/StructuredPhp.php": STRUCTURED_PHP,
    "src/RangeControl.php": RANGE_CONTROL,
    "src/ComputedEcho.php": COMPUTED_ECHO_TEMPLATE,
    "src/InterpolatedTemplate.php": INTERPOLATED_TEMPLATE,
    "src/RenderedAttributes.php": RENDERED_ATTRIBUTES_TEMPLATE,
    "src/BooleanLayout.php": BOOLEAN_LAYOUT,
    "src/BooleanRange.php": BOOLEAN_RANGE,
    "src/Parameters.php": """<?php
namespace App;
function measure(int $count): int {
    $get = static fn () => $count;
    return $get();
}
""",
    "src/ParameterCalls.php": r"""<?php
namespace ClientCalls;
use function App\measure as tally;
echo /* 🧪 */ tally(count: 12);
$callback = tally(...);
echo $callback(count: 4);
""",
    "src/ParameterShadow.php": """<?php
namespace Shadow;
function measure(int $count): int { return $count; }
echo measure(count: 7);
""",
    "src/ParameterDocs.php": """<?php
namespace App;
class FastResult {}
class SlowResult {}
/**
 * Keep $select in the prose.
 * @param bool $select 🧪 Description of $select.
 * @param callable(int $select): string $format
 * @phpstan-assert-if-true =true $select
 * @phpstan-return ($select is true ? FastResult : SlowResult) keep $select here
 * @psalm-return list<($select is true ? FastResult : SlowResult)>|'$select is true'
 */
#[\\Example(/** @param bool $select */ true)]
function choose(bool $select, ?callable $format = null): object {
    return $select ? new FastResult() : new SlowResult();
}
$chosen = choose(select: true);
echo get_class($chosen);
""",
    "src/ParameterDocCalls.php": r"""<?php
namespace ClientCalls;
use function App\choose as decide;
$pick = decide(...);
echo get_class($pick(/* 🧪 */ select: false));

function first($key) {}
function second($key) {}
function ambiguous(bool $which) {
    $ambiguous = $which ? first(...) : second(...);
    $ambiguous(key: 1);
}
""",
    "src/Original.php": "<?php\nnamespace App;\nclass Original {}\n",
    "src/Metric.php": r"""<?php
namespace App;
#[\Attribute]
class Metric {
    /** @param int $quantity */
    public function __construct(int $quantity) { echo $quantity; }
    /** @param int $factor */
    public function scale(int $factor): int { return $factor * 2; }
}
class MetricChild extends Metric {}
class UnrelatedMetric {
    public function scale(int $factor): int { return $factor; }
}
""",
    "src/TraitPricing.php": """<?php
namespace App;
trait Pricing {
    /** @param int $price */
    public function price(int $price): int { return $price * 2; }
}
trait AlternatePricing {
    public function price(int $price): int { return $price + 10; }
}
trait ChosenPricing {
    use Pricing, AlternatePricing {
        Pricing::price insteadof AlternatePricing;
        Pricing::price as selectedPrice;
        AlternatePricing::price as fallbackPrice;
    }
    public function preview(): int { return $this->selectedPrice(price: 4); }
}
class PricingHost { use ChosenPricing { selectedPrice as checkoutPrice; } }
class AlternateHost {
    use Pricing, AlternatePricing { AlternatePricing::price insteadof Pricing; }
}
""",
    "src/TraitPricingCalls.php": """<?php
namespace App;
$active = new PricingHost();
echo $active->price(price: 3);
echo $active->selectedPrice(price: 5);
$checkout = $active->checkoutPrice(...);
echo $checkout(/* 🧪 */ price: 6);
echo $active->preview();
echo $active->fallbackPrice(price: 7);
echo (new AlternateHost())->price(price: 8);
""",
    "src/ChargeContract.php": """<?php
namespace App;
interface ChargeContract {
    /** @param int $value */
    public function charge(int $value): int;
}
interface EstimateContract {
    /** @param int $input */
    public function estimate(int $input): int;
}
""",
    "src/ChargeTrait.php": """<?php
namespace App;
trait ChargeTrait {
    /** @param int $amount */
    public function quote(int $amount): int { return $amount * 2; }
}
class ChargeProvider implements ChargeContract {
    use ChargeTrait { quote as charge; }
}
class EstimateProvider implements EstimateContract {
    use ChargeTrait { quote as estimate; }
}
""",
    "src/ChargeOverride.php": """<?php
namespace App;
class ChargeOverride extends ChargeProvider {
    /** @param int $units */
    public function charge(int $units): int {
        return parent::charge(amount: $units) + 1;
    }
}
""",
    "src/ChargeCalls.php": """<?php
namespace App;
function dispatchCharge(ChargeContract $provider): int {
    return $provider->charge(/* 🧪 */ amount: 3);
}
$base = new ChargeProvider();
echo dispatchCharge($base);
echo $base->quote(amount: 4);
echo (new ChargeOverride())->charge(units: 5);
echo (new EstimateProvider())->estimate(amount: 6);
""",
    "src/AbstractBuild.php": """<?php
namespace App;
trait AbstractBuild {
    /** @param int $requested */
    abstract public function build(int $requested): int;
}
trait ExtraBuild {
    /** @param int $extra */
    abstract public function build(int $extra): int;
}
trait BuildRequirements {
    use AbstractBuild { build as assemble; }
}
""",
    "src/BuildImplementations.php": """<?php
namespace App;
class BuildParent {
    /** @param int $units */
    public function assemble(int $units): int { return $units + 1; }
}
class OwnedBuild extends BuildParent {
    use BuildRequirements, ExtraBuild { BuildRequirements::build insteadof ExtraBuild; }
    /** @param int $value */
    public function build(int $value): int { return $value + 2; }
}
trait ConcreteBuild {
    /** @param int $quantity */
    public function build(int $quantity): int { return $quantity + 3; }
}
class ComposedBuild extends BuildParent {
    use BuildRequirements, ConcreteBuild;
}
""",
    "src/AbstractBuildCalls.php": """<?php
namespace App;
$owned = new OwnedBuild();
$composed = new ComposedBuild();
echo $owned->build(value: 3);
echo $owned->assemble(/* 🧪 */ units: 4);
echo $composed->build(quantity: 6);
""",
    "src/DischargedTrait.php": """<?php
namespace App;
trait DischargedRequirement {
    abstract public function label(string $requestedText): string;
}
trait DischargedImplementation {
    use DischargedRequirement;
    public function label(string $providedText): string { return $providedText; }
}
class OrdinaryLabel {
    use DischargedImplementation;
    public function label(int $number): int { return $number; }
}
echo (new OrdinaryLabel())->label(number: 2);
""",
    "src/PrivateRequirement.php": """<?php
namespace App;
trait PrivateRequirement {
    /** @param int $required */
    abstract private function calculate(int $required): int;
    public function run(): int { return $this->calculate(amount: 2); }
}
trait PrivateProvider {
    /** @param int $amount */
    private function calculate(int $amount): int { return $amount + 10; }
}
""",
    "src/PrivateImplementation.php": """<?php
namespace App;
class PrivateOwner {
    use PrivateRequirement;
    /** @param int $amount */
    private function calculate(int $amount): int { return $amount * 2; }
    public function direct(PrivateChild $child): int { return $child->calculate(amount: 3); }
    public function callable(PrivateChild $child): int {
        $compute = $child->calculate(...);
        return $compute(/* 🧪 */ amount: 5);
    }
}
class PrivateChild extends PrivateOwner {
    private function calculate(int $amount): int { return $amount + 100; }
    public function child(): int { return $this->calculate(amount: 9); }
}
class PrivateComposed { use PrivateRequirement, PrivateProvider; }
$child = new PrivateChild();
echo $child->run(), $child->direct($child), $child->callable($child), $child->child();
echo (new PrivateComposed())->run();
""",
    "src/StaticRequirement.php": """<?php
namespace App;
trait StaticRequirement {
    abstract private static function measure(int $required): int;
}
class StaticOwner {
    use StaticRequirement;
    private static function measure(int $length): int { return $length * 2; }
    public static function exact(): int { return self::measure(length: 2); }
    public static function late(): int { return static::measure(inherited: 3); }
}
class StaticChild extends StaticOwner {
    public static function measure(int $inherited): int { return $inherited * 3; }
}
class AmbiguousStaticOwner {
    private static function inspect(int $amount): int { return $amount; }
    public static function read(): int { return static::inspect(amount: 4); }
}
class AmbiguousStaticChild extends AmbiguousStaticOwner {
    public static function inspect(int $amount): int { return $amount + 1; }
}
echo StaticChild::exact(), StaticChild::late();
echo AmbiguousStaticOwner::read(), AmbiguousStaticChild::read();
""",
    "src/PromotedEnvelope.php": """<?php
namespace App;
class PromotedEnvelope {
    /** @param string $envelopeId */
    public function __construct(public readonly string $envelopeId) { echo $envelopeId; }
    public function describe(): string { return $this->envelopeId; }
}
class PromotedChild extends PromotedEnvelope {}
class UnrelatedEnvelope { public string $envelopeId = 'unrelated'; }
""",
    "src/PromotedEnvelopeCalls.php": """<?php
namespace App;
$envelope = new PromotedChild(envelopeId: 'a');
echo $envelope->describe();
echo /* 🧪 */ $envelope->envelopeId;
echo $envelope->{'envelopeId'};
echo (new UnrelatedEnvelope())->envelopeId;
""",
    "src/HookedPromotion.php": """<?php
namespace App;
class HookedPromotion {
    public function __construct(public int $score { set => $value + 1; get => $this->score; }) {}
}
$record = new HookedPromotion(score: 5);
echo $record->score;
""",
    "src/TraitPromotion.php": """<?php
namespace App;
trait TraitPromotion {
    public function __construct(public int $ticket) {}
    public function ticket(): int { return $this->ticket; }
}
class PromotedByTrait { use TraitPromotion; }
$record = new PromotedByTrait(ticket: 7);
echo $record->ticket(), $record->ticket;
""",
    "src/ConflictingPromotion.php": """<?php
namespace App;
class ConflictingPromotion {
    public function __construct(public int $token) {}
    public function lookup(string $field): int { return $this->$field; }
}
""",
    "src/LocalClosureParameters.php": """<?php
namespace App;
function runClosures(): array {
    $delta = 2;
    $callback = /** @param int $value The input. */ function (int $value) use ($delta): int {
        $read = fn (): int => $value;
        return $read() + $delta;
    };
    $alias = $callback;
    $arrow = static fn (int $index): int => $index + 10;
    return [
        $callback(value: 3),
        $alias(/* 🧪 */ value: 4),
        $arrow(index: 1),
        (fn (int $direct): int => $direct + 1)(direct: 3),
    ];
}
echo implode(',', runClosures());
""",
    "src/UnsafeClosureParameters.php": """<?php
namespace App;
function returnCallback(): callable {
    $escaped = fn (int $returned): int => $returned;
    return $escaped;
}
function withUnpackedArguments(array $args): int {
    $callback = fn (int $unpacked): int => $unpacked;
    return $callback(...$args);
}
function withCallableAlternatives(bool $condition): int {
    $callback = fn (int $ambiguous): int => $ambiguous;
    if ($condition) {
        $callback = fn (int $ambiguous): int => $ambiguous + 1;
    }
    return $callback(ambiguous: 2);
}
$globalCallback = fn (int $globalInput): int => $globalInput;
""",
    "src/MetricCalls.php": r"""<?php
namespace App;
#[Metric(quantity: 5)]
class Marked {}
$metric = new MetricChild(/* 🧪 */ quantity: 3);
$anonymous = new class(quantity: 4) extends Metric {};
echo $metric->scale(factor: 6);
$calculate = $metric->scale(...);
echo $calculate(factor: 7);
echo (new UnrelatedMetric())->scale(factor: 8);
(new \ReflectionClass(Marked::class))->getAttributes()[0]->newInstance();
""",
    "src/RenameContract.php": """<?php
namespace App;
interface RenameContract {
    /** @param int $value */
    public function transfer(int $value): int;
}
""",
    "src/RenameImplementation.php": """<?php
namespace App;
class RenameImplementation implements RenameContract {
    /** @param int $amount */
    public function transfer(int $amount): int {
        $read = fn () => $amount;
        return $read() * 2;
    }
}
""",
    "src/RenameOverride.php": """<?php
namespace App;
class RenameOverride extends RenameImplementation {
    /** @param int $units */
    public function transfer(int $units): int {
        return parent::transfer(amount: $units) + 1;
    }
}
""",
    "src/RenameContractCalls.php": """<?php
namespace App;
function dispatchTransfer(RenameContract $contract): int {
    return $contract->transfer(/* 🧪 */ amount: 3);
}
echo dispatchTransfer(new RenameImplementation());
echo (new RenameOverride())->transfer(units: 4);
""",
    "src/UnpackProvider.php": """<?php
namespace App;
function unpackScale(int $base, int $precision): int { return $base * $precision; }
function duplicateUnpackKey(int $units): int { return $units; }
function sharedUnpackKey(int $width): int { return $width; }
""",
    "src/UnpackCalls.php": r"""<?php
namespace App;
const UNPACK_BASE = ['base' => 9];
echo unpackScale(...['0' => 2, 'precision' => 3]);
echo unpackScale(...[4, ...(/* 🧪 */ ["pre\x63ision" => 5])]);
echo unpackScale(...UNPACK_BASE, ...['precision' => 11]);
echo duplicateUnpackKey(...['units' => 6, 'units' => 7]);
function unpackSharedArray(): array {
    return [sharedUnpackKey(...($saved = ['width' => 6])), $saved];
}
function unpackLocalClosure(): int {
    $callback = fn (int $item): int => $item;
    return $callback(...['item' => 17]);
}
echo unpackLocalClosure();
""",
    "src/SharedForwardingProvider.php": """<?php
namespace App;
function sharedForwardingTarget(int $width): int { return $width; }
function competingForwardingTarget(int $other): int { return $other; }
function unrelatedForwardingTarget(int $height): int { return $height; }
""",
    "src/SharedForwardingCalls.php": r"""<?php
namespace App;
function runSharedForwarding(): int {
    $args = [/* 🧪 */ "wi\x64th" => 17];
    $copy = $args;
    call_user_func_array('App\\sharedForwardingTarget', $args);
    return \call_user_func('call_user_func_array', 'App\\sharedForwardingTarget', $copy);
}
function competingSharedForwarding(): int {
    $args = ['other' => 29];
    \call_user_func_array('App\\competingForwardingTarget', $args);
    return \call_user_func_array('App\\competingForwardingTargetAgain', $args);
}
function competingForwardingTargetAgain(int $other): int { return $other; }
function observeSharedForwarding(): array {
    $args = ['height' => 41];
    return [\call_user_func_array('App\\unrelatedForwardingTarget', $args), $args];
}
echo runSharedForwarding(), competingSharedForwarding(), json_encode(observeSharedForwarding());
""",
    "src/ForwardingOverride.php": "<?php namespace App;\n",
    "src/BranchForwardingProvider.php": """<?php
namespace App;
function branchForwardingTarget(int $branchWidth): int { return $branchWidth; }
function maybeSizeTarget(int $maybeSize): int { return $maybeSize; }
function mutatedLengthTarget(int $mutatedLength): int { return $mutatedLength; }
function observedCodeTarget(int $observedCode): int { return $observedCode; }
function observedSymbolTarget(int $observedSymbol): int { return $observedSymbol; }
function mutatedSymbolTarget(int $mutatedSymbol): int { return $mutatedSymbol; }
function branchCompetitorA(int $branchUnits): int { return $branchUnits; }
function branchCompetitorB(int $branchUnits): int { return $branchUnits; }
""",
    "src/BranchForwardingCalls.php": r"""<?php
namespace App;
function chooseBranchWidth(bool $branch, bool $alternate): int {
    $base = [/* 🧪 */ "bran\x63hWidth" => 17];
    if ($branch === true) {
        $args = $base;
    } elseif (!$alternate) {
        $args = ['branchWidth' => 29];
    } else {
        $terminal = ['branchWidth' => 13];
        return \call_user_func_array('App\\branchForwardingTarget', $terminal);
    }
    return \call_user_func('call_user_func_array', 'App\\branchForwardingTarget', $args);
}
function continueAfterReturn(bool $skip): int {
    if ($skip) {
        return 0;
    }
    $args = ['branchWidth' => 23];
    return \call_user_func_array('App\\branchForwardingTarget', $args);
}
function missingBranchOrigin(bool $flag): int {
    if ($flag) {
        $args = ['maybeSize' => 1];
    }
    return \call_user_func_array('App\\maybeSizeTarget', $args);
}
function mutateBranchOrigin(bool $flag): int {
    $args = ['mutatedLength' => 2];
    if ($flag) {
        $args['mutatedLength'] = 3;
    }
    return \call_user_func_array('App\\mutatedLengthTarget', $args);
}
function compareBranchOrigin(): int {
    $args = ['observedCode' => 4];
    if ($args === ['observedCode' => 4]) {
        return \call_user_func_array('App\\observedCodeTarget', $args);
    }
    return 0;
}
function readAnotherArray(): array {
    $args = ['observedSymbol' => 5];
    $names = ['var_name' => 'args'];
    \call_user_func_array('App\\observedSymbolTarget', $args);
    return \call_user_func_array('compact', $names);
}
function overwriteAnotherArray(): int {
    $args = ['mutatedSymbol' => 6];
    $variables = ['array' => ['args' => ['mutatedSymbol' => 7]]];
    \call_user_func_array('extract', $variables);
    return \call_user_func_array('App\\mutatedSymbolTarget', $args);
}
function chooseCompetingTarget(bool $flag): int {
    $args = ['branchUnits' => 8];
    if ($flag) {
        return \call_user_func_array('App\\branchCompetitorA', $args);
    }
    return \call_user_func_array('App\\branchCompetitorB', $args);
}
echo json_encode([chooseBranchWidth(true, true), chooseBranchWidth(false, false),
    chooseBranchWidth(false, true), continueAfterReturn(true), continueAfterReturn(false),
    readAnotherArray(), overwriteAnotherArray(), chooseCompetingTarget(true), chooseCompetingTarget(false)]);
""",
    "src/AmbiguousContract.php": """<?php
namespace App;
interface AmbiguousContract {
    public function distribute(int $first, int $second): void;
}
class DistributeLeft implements AmbiguousContract {
    public function distribute(int $weight, int $remaining): void {}
}
class DistributeRight implements AmbiguousContract {
    public function distribute(int $remaining, int $weight): void {}
}
function routeAmbiguous(AmbiguousContract $contract): void {
    $contract->distribute(weight: 3, remaining: 5);
}
""",
    "src/Consumer.php": r"""<?php
namespace App;
use App\Original;
function make(): Original { return new Original(); }
""",
    "src/Contract.php": """<?php
namespace App;
interface Contract {
    public function run(): void;
}
""",
    "src/Base.php": """<?php
namespace App;
abstract class Base implements Contract {}
""",
    "src/Provider.php": """<?php
namespace App;
trait Provider {
    private function execute(): void {}
}
""",
    "src/Worker.php": """<?php
namespace App;
class Worker extends Base {
    use Provider {
        execute as public run;
        execute as public preview;
    }
}
""",
    "src/Direct.php": """<?php
namespace App;
class Direct extends Base {
    public function run(): void {}
}
""",
    "src/Existing.php": """<?php
namespace App;
class Existing {
    public function run(): void {}
}
class Adopted extends Existing implements Contract {}
""",
    "src/Caller.php": """<?php
namespace App;
function invoke(Worker $worker): void { $worker->run(); $worker->preview(); }
""",
    "src/Missing.php": """<?php
namespace App;
final class Missing implements Contract {
}
""",
    "src/Create.php": """<?php
namespace Main;
function create() { /* 👋 */ return new Original(); }
""",
    "src/Describe.php": r"""<?php
namespace App;
#[Example]
function describe(int $id) {
    if ($id < 0) { throw new \InvalidArgumentException(); }
    return new Original();
}
""",
}

# Consumer's open version adds a use site absent from the saved file.
OPEN_CONSUMER = SOURCES["src/Consumer.php"] + "function copy(): Original { return new Original(); }\n"

CAPABILITIES = {
    "workspace": {"workspaceEdit": {"documentChanges": True, "resourceOperations": ["rename"]}},
    "textDocument": {
        "rename": {"prepareSupport": True},
        "codeAction": {"codeActionLiteralSupport": {"codeActionKind": {
            "valueSet": ["quickfix", "refactor", "refactor.rewrite"],
        }}},
    },
}


def offset_at(text, point):
    lines = text.split("\n")
    line = point["line"]
    units = point["character"]
    if line < 0 or units < 0:
        raise ValueError(f"Negative edit position: {point}")
    prefix = lines[line].encode("utf-16-le")[:units * 2].decode("utf-16-le")
    if len(prefix.encode("utf-16-le")) != units * 2:
        raise ValueError(f"Out-of-bounds edit position: {point}")
    return sum(len(before) + 1 for before in lines[:line]) + len(prefix)


def apply_workspace_edit(edit, sources):
    result = sources.copy()
    changes = [{"textDocument": {"uri": uri}, "edits": edits}
               for uri, edits in edit.get("changes", {}).items()]
    changes.extend(edit.get("documentChanges", []))
    for change in changes:
        if change.get("kind") == "rename":
            old, new = change["oldUri"], change["newUri"]
            if new in result:
                raise ValueError(f"Rename would overwrite {new}")
            result[new] = result.pop(old)
            continue
        uri = change["textDocument"]["uri"]
        text = result[uri]
        edits = [(offset_at(text, item["range"]["start"]),
                  offset_at(text, item["range"]["end"]), item["newText"]) for item in change["edits"]]
        limit = len(text)
        # Apply from the end while preserving the response order of inserts
        # at the same position.
        for _, (start, end, replacement) in sorted(
                enumerate(edits), key=lambda pair: (*pair[1][:2], pair[0]), reverse=True):
            if not start <= end <= limit:
                raise ValueError(f"Overlapping or reversed edits in {uri}")
            text = text[:start] + replacement + text[end:]
            limit = start
        result[uri] = text
    return result


def locations(result):
    items = [result] if isinstance(result, dict) else result or []
    return [location_key(item.get("targetUri", item.get("uri")),
                         item.get("targetSelectionRange", item.get("selectionRange", item.get("range"))))
            for item in items]


async def measure(command, root, license_mode, command_version=None):
    source_dir = root / "src"
    source_dir.mkdir()
    (root / "composer.json").write_text(json.dumps({"autoload": {"psr-4": {"App\\": "src/"}}}))
    paths = {name: root / name for name in SOURCES}
    sources = {paths[name].as_uri(): text for name, text in SOURCES.items()}
    for name, path in paths.items():
        path.write_bytes(SOURCES[name].encode("utf-8"))
    consumer = paths["src/Consumer.php"].as_uri()
    sources[consumer] = OPEN_CONSUMER
    checks = {}
    options = {"diagnostics": {"undefinedClass": True}, "formattingEmbedded": True}

    def at(name, needle, within=0):
        name = "src/" + name + ".php"
        return request(paths[name], sources[paths[name].as_uri()], needle, within)

    def target(name, needle, symbol):
        name = "src/" + name + ".php"
        uri = paths[name].as_uri()
        return span(uri, sources[uri], needle, len(symbol), needle.index(symbol))

    async with benchmark_server(command, root, 20, options, CAPABILITIES) as (session, info, *_):
        advertised = info["capabilities"]
        await asyncio.wait_for(session.wait_index(), 20)

        async def open_file(name):
            uri = paths["src/" + name + ".php"].as_uri()
            await session.notify("textDocument/didOpen", {"textDocument": {
                "uri": uri, "languageId": "php", "version": 1, "text": sources[uri],
            }})

        async def update_text(file, text, version):
            uri = paths["src/" + file + ".php"].as_uri()
            await session.notify("textDocument/didChange", {
                "textDocument": {"uri": uri, "version": version}, "contentChanges": [{"text": text}],
            })
            sources[uri] = text

        for name in ("Consumer", "Worker", "Missing", "Create", "Describe", "Parameters"):
            await open_file(name)

        async def probe(name, capability, method, params, verify):
            if not advertised.get(capability):
                checks[name] = {"status": "not_advertised", "capability": capability}
                return None
            try:
                response = await session.request(method, params)
            except RequestError as error:
                checks[name] = {"status": "request_error", "code": error.code, "message": error.message}
                return None
            try:
                actual, expected = verify(response)
                checks[name] = {"status": "pass" if actual == expected else "mismatch",
                                "actual": actual, "expected": expected}
            except (KeyError, ValueError, TypeError, IndexError) as error:
                checks[name] = {"status": "invalid_result", "error": str(error)}
            return response

        def edit_result(edit, expected):
            before = sources
            after = apply_workspace_edit(edit or {}, before)
            changed = {uri: after.get(uri) for uri in sorted(before.keys() | after.keys())
                       if before.get(uri) != after.get(uri)}
            return changed, expected

        original_uri = paths["src/Original.php"].as_uri()
        describe = paths["src/Describe.php"].as_uri()
        namespace_cursor = at("Original", "namespace App", len("namespace "))
        namespace_range = {"start": namespace_cursor["position"],
                           "end": {**namespace_cursor["position"],
                                   "character": namespace_cursor["position"]["character"] + 3}}
        moved_uri = (source_dir / "Moved" / "Original.php").as_uri()
        moved_namespace = {
            original_uri: None,
            moved_uri: sources[original_uri].replace("namespace App;", "namespace App\\Moved;"),
            consumer: OPEN_CONSUMER.replace("use App\\Original;", "use App\\Moved\\Original;"),
            describe: sources[describe].replace("new Original()", "new \\App\\Moved\\Original()"),
        }
        namespace_move = {**namespace_cursor, "newName": "App\\Moved"}
        await probe("psr4_namespace_move_from_closed_file", "renameProvider", "textDocument/rename",
                    namespace_move, lambda edit: edit_result(edit, moved_namespace))

        await open_file("Original")
        await probe("prepare_namespace_rename", "renameProvider", "textDocument/prepareRename",
                    namespace_cursor,
                    lambda answer: (answer, {"range": namespace_range, "placeholder": "App"}))
        await probe("psr4_namespace_move_with_open_consumer", "renameProvider", "textDocument/rename",
                    namespace_move, lambda edit: edit_result(edit, moved_namespace))

        renamed_uri = (source_dir / "Renamed.php").as_uri()
        await probe("psr4_rename_with_open_consumer", "renameProvider", "textDocument/rename",
                    {**at("Original", "class Original", len("class ")), "newName": "Renamed"},
                    lambda edit: edit_result(edit, {
                        original_uri: None,
                        renamed_uri: sources[original_uri].replace("Original", "Renamed"),
                        consumer: OPEN_CONSUMER.replace("Original", "Renamed"),
                        describe: sources[describe].replace("Original", "Renamed"),
                    }))

        worker = paths["src/Worker.php"].as_uri()
        caller = paths["src/Caller.php"].as_uri()
        await probe("trait_alias_rename", "renameProvider", "textDocument/rename",
                    {**at("Worker", "public preview", len("public ")), "newName": "dispatch"},
                    lambda edit: edit_result(edit, {
                        worker: sources[worker].replace("public preview", "public dispatch"),
                        caller: sources[caller].replace("->preview", "->dispatch"),
                    }))

        parameters = paths["src/Parameters.php"].as_uri()
        parameter_calls = paths["src/ParameterCalls.php"].as_uri()
        expected_parameter_edits = {
            parameters: sources[parameters].replace("$count", "$amount"),
            parameter_calls: sources[parameter_calls].replace("count:", "amount:"),
        }
        await probe("function_parameter_and_closed_named_callers", "renameProvider", "textDocument/rename",
                    {**at("Parameters", "$count", 1), "newName": "amount"},
                    lambda edit: edit_result(edit, expected_parameter_edits))
        await probe("closed_label_to_open_parameter_rename", "renameProvider", "textDocument/rename",
                    {**at("ParameterCalls", "count: 4"), "newName": "amount"},
                    lambda edit: edit_result(edit, expected_parameter_edits))

        parameter_docs = paths["src/ParameterDocs.php"].as_uri()
        parameter_doc_calls = paths["src/ParameterDocCalls.php"].as_uri()
        expected = sources[parameter_docs]
        for old, new in (
            ("@param bool $select 🧪", "@param bool $selected 🧪"),
            ("=true $select\n", "=true $selected\n"),
            ("($select is true ?", "($selected is true ?"),
            ("choose(bool $select", "choose(bool $selected"),
            ("return $select ?", "return $selected ?"),
            ("choose(select:", "choose(selected:"),
        ):
            expected = expected.replace(old, new)
        cursor = at("ParameterDocs", "bool $select,", len("bool $"))
        selection = cursor["position"]
        await probe("closed_parameter_prepare_rename", "renameProvider", "textDocument/prepareRename", cursor,
                    lambda result: (result, {"placeholder": "select", "range": {
                        "start": selection,
                        "end": {**selection, "character": selection["character"] + len("select")},
                    }}))
        expected_doc_edits = {
            parameter_docs: expected,
            parameter_doc_calls: sources[parameter_doc_calls].replace("select:", "selected:"),
        }
        await probe("closed_function_parameter_phpdoc_rename", "renameProvider", "textDocument/rename",
                    {**cursor, "newName": "selected"},
                    lambda edit: edit_result(edit, expected_doc_edits))
        label = at("ParameterDocCalls", "select: false")
        selection = label["position"]
        await probe("named_argument_prepare_uses_caller_range", "renameProvider", "textDocument/prepareRename",
                    at("ParameterDocCalls", "select: false", len("select")),
                    lambda result: (result, {"placeholder": "select", "range": {
                        "start": selection,
                        "end": {**selection, "character": selection["character"] + len("select")},
                    }}))
        await probe("ambiguous_callable_label_cannot_prepare", "renameProvider", "textDocument/prepareRename",
                    at("ParameterDocCalls", "key: 1"), lambda result: (result, None))
        await probe("closed_label_to_parameter_in_same_file", "renameProvider", "textDocument/rename",
                    {**at("ParameterDocs", "select: true"), "newName": "selected"},
                    lambda edit: edit_result(edit, expected_doc_edits))
        for name, open_next in (
            ("closed_label_to_closed_parameter", None),
            ("open_label_to_closed_parameter", "ParameterDocCalls"),
            ("open_label_to_open_parameter", "ParameterDocs"),
        ):
            if open_next:
                await open_file(open_next)
            edit = await probe(name, "renameProvider", "textDocument/rename",
                               {**label, "newName": "selected"},
                               lambda edit: edit_result(edit, expected_doc_edits))
        if checks["open_label_to_open_parameter"]["status"] == "pass":
            edited = apply_workspace_edit(edit, sources)[parameter_docs]
            await update_text("ParameterDocs", edited, 2)
            await probe("conditional_type_after_parameter_rename", "typeDefinitionProvider",
                        "textDocument/typeDefinition", at("ParameterDocs", "$chosen);", 1),
                        lambda result: (locations(result), [target("ParameterDocs", "class FastResult", "FastResult")]))
        else:
            checks["conditional_type_after_parameter_rename"] = {
                "status": "prerequisite_failed",
                "prerequisite": "open_label_to_open_parameter",
            }

        metric = paths["src/Metric.php"].as_uri()
        metric_calls = paths["src/MetricCalls.php"].as_uri()
        await probe("inherited_constructor_named_parameter_rename", "renameProvider", "textDocument/rename",
                    {**at("MetricCalls", "quantity: 3"), "newName": "units"},
                    lambda edit: edit_result(edit, {
                        metric: sources[metric].replace("$quantity", "$units"),
                        metric_calls: sources[metric_calls].replace("quantity:", "units:"),
                    }))
        await probe("inherited_method_named_parameter_rename", "renameProvider", "textDocument/rename",
                    {**at("MetricCalls", "factor: 7"), "newName": "multiplier"},
                    lambda edit: edit_result(edit, {
                        metric: sources[metric].replace("$factor", "$multiplier", 3),
                        metric_calls: sources[metric_calls].replace("factor:", "multiplier:", 2),
                    }))

        trait_pricing = paths["src/TraitPricing.php"].as_uri()
        trait_calls = paths["src/TraitPricingCalls.php"].as_uri()
        trait_edits = {
            trait_pricing: sources[trait_pricing].replace("$price", "$total", 3)
                .replace("selectedPrice(price:", "selectedPrice(total:"),
            trait_calls: sources[trait_calls].replace("price:", "total:", 3),
        }
        for name, cursor in (
            ("trait_parameter_renames_composed_calls", at("TraitPricing", "int $price):", len("int $"))),
            ("nested_trait_alias_argument_renames_parameter", at("TraitPricingCalls", "price: 6")),
        ):
            await probe(name, "renameProvider", "textDocument/rename", {**cursor, "newName": "total"},
                        lambda edit: edit_result(edit, trait_edits))

        charge_edits = {}
        for file, spellings in (
            ("ChargeContract", ("$value", "$input")),
            ("ChargeTrait", ("$amount",)),
            ("ChargeOverride", ("$units", "amount:")),
            ("ChargeCalls", ("amount:", "units:")),
        ):
            uri = paths[f"src/{file}.php"].as_uri()
            rewritten = sources[uri]
            for spelling in spellings:
                rewritten = rewritten.replace(spelling, "$total" if spelling.startswith("$") else "total:")
            charge_edits[uri] = rewritten
        for name, cursor in (
            ("interface_parameter_renames_trait_contract", at("ChargeContract", "int $value):", len("int $"))),
            ("trait_parameter_renames_interface_contract", at("ChargeTrait", "int $amount):", len("int $"))),
            ("trait_contract_rename_from_interface_typed_call", at("ChargeCalls", "amount: 3")),
        ):
            await probe(name, "renameProvider", "textDocument/rename", {**cursor, "newName": "total"},
                        lambda edit: edit_result(edit, charge_edits))

        abstract_edits = {}
        for file, spellings in (
            ("AbstractBuild", ("$requested", "$extra")),
            ("BuildImplementations", ("$units", "$value", "$quantity")),
            ("AbstractBuildCalls", ("value:", "units:", "quantity:")),
        ):
            uri = paths[f"src/{file}.php"].as_uri()
            rewritten = sources[uri]
            for spelling in spellings:
                rewritten = rewritten.replace(spelling, "$total" if spelling.startswith("$") else "total:")
            abstract_edits[uri] = rewritten
        for name, cursor in (
            ("abstract_trait_requirement_renames_implementations",
             at("AbstractBuild", "int $requested):", len("int $"))),
            ("inherited_alias_argument_renames_abstract_trait_requirement",
             at("AbstractBuildCalls", "units: 4")),
            ("concrete_trait_argument_renames_abstract_trait_requirement",
             at("AbstractBuildCalls", "quantity: 6")),
        ):
            await probe(name, "renameProvider", "textDocument/rename", {**cursor, "newName": "total"},
                        lambda edit: edit_result(edit, abstract_edits))

        discharged = paths["src/DischargedTrait.php"].as_uri()
        await probe("nested_concrete_trait_discharges_abstract_requirement", "renameProvider", "textDocument/rename",
                    {**at("DischargedTrait", "$requestedText", 1), "newName": "labelText"},
                    lambda edit: edit_result(edit, {
                        discharged: sources[discharged].replace("$requestedText", "$labelText")
                            .replace("$providedText", "$labelText"),
                    }))

        requirement_uri = paths["src/PrivateRequirement.php"].as_uri()
        implementation_uri = paths["src/PrivateImplementation.php"].as_uri()
        parent, child = sources[implementation_uri].split("class PrivateChild", 1)
        private_edits = {
            requirement_uri: sources[requirement_uri].replace("$required", "$total")
                .replace("$amount", "$total").replace("amount:", "total:"),
            implementation_uri: parent.replace("$amount", "$total").replace("amount:", "total:")
                + "class PrivateChild" + child,
        }
        for name, cursor in (
            ("private_trait_requirement_updates_its_implementations",
             at("PrivateRequirement", "int $required):", len("int $"))),
            ("private_scope_first_class_argument_rename", at("PrivateImplementation", "amount: 5")),
        ):
            await probe(name, "renameProvider", "textDocument/rename", {**cursor, "newName": "total"},
                        lambda edit: edit_result(edit, private_edits))
        await probe("child_private_parameter_is_a_separate_binding", "renameProvider", "textDocument/rename",
                    {**at("PrivateImplementation", "amount: 9"), "newName": "own"},
                    lambda edit: edit_result(edit, {
                        implementation_uri: parent + "class PrivateChild"
                            + child.replace("$amount", "$own").replace("amount:", "own:"),
                    }))
        static_uri = paths["src/StaticRequirement.php"].as_uri()
        await probe("self_static_call_keeps_private_scope", "renameProvider", "textDocument/rename",
                    {**at("StaticRequirement", "length: 2"), "newName": "width"},
                    lambda edit: edit_result(edit, {
                        static_uri: sources[static_uri].replace("$required", "$width")
                            .replace("$length", "$width").replace("length:", "width:"),
                    }))
        await probe("late_static_call_with_independent_parameters_cannot_prepare", "renameProvider",
                    "textDocument/prepareRename", at("StaticRequirement", "amount: 4"),
                    lambda result: (result, None))

        envelope_uri = paths["src/PromotedEnvelope.php"].as_uri()
        envelope_calls_uri = paths["src/PromotedEnvelopeCalls.php"].as_uri()
        expected_envelope = {
            envelope_uri: sources[envelope_uri].replace("$envelopeId", "$referenceId", 3)
                .replace("->envelopeId", "->referenceId"),
            envelope_calls_uri: sources[envelope_calls_uri].replace("envelopeId:", "referenceId:")
                .replace("$envelope->envelopeId", "$envelope->referenceId")
                .replace("{'envelopeId'}", "{'referenceId'}"),
        }
        for name, cursor in (
            ("promoted_declaration_renames_parameter_and_property",
             at("PromotedEnvelope", "string $envelopeId)", len("string $"))),
            ("promoted_named_argument_renames_parameter_and_property",
             at("PromotedEnvelopeCalls", "envelopeId: 'a'")),
            ("promoted_property_access_renames_parameter_and_property",
             at("PromotedEnvelopeCalls", "$envelope->envelopeId", len("$envelope->"))),
        ):
            await probe(name, "renameProvider", "textDocument/rename",
                        {**cursor, "newName": "referenceId"},
                        lambda edit: edit_result(edit, expected_envelope))
        await open_file("PromotedEnvelopeCalls")
        literal_cursor = at("PromotedEnvelopeCalls", "'envelopeId'", 1)
        literal_start = literal_cursor["position"]
        await probe("promoted_literal_prepare_uses_identifier_range", "renameProvider",
                    "textDocument/prepareRename", literal_cursor,
                    lambda result: (result, {"placeholder": "envelopeId", "range": {
                        "start": literal_start,
                        "end": {**literal_start, "character": literal_start["character"] + len("envelopeId")},
                    }}))
        await probe("open_literal_promoted_property_access_rename", "renameProvider", "textDocument/rename",
                    {**literal_cursor, "newName": "referenceId"},
                    lambda edit: edit_result(edit, expected_envelope))
        for file, name, new_name in (
            ("HookedPromotion", "score", "points"),
            ("TraitPromotion", "ticket", "voucher"),
        ):
            uri = paths[f"src/{file}.php"].as_uri()
            expected = sources[uri].replace(f"${name}", f"${new_name}")
            expected = expected.replace(f"{name}:", f"{new_name}:").replace(f"->{name};", f"->{new_name};")
            await probe(f"{file}_property_parameter_rename", "renameProvider", "textDocument/rename",
                        {**at(file, f"{name}:"), "newName": new_name},
                        lambda edit: edit_result(edit, {uri: expected}))
        await probe("dynamic_promoted_property_usage_cannot_prepare", "renameProvider",
                    "textDocument/prepareRename", at("ConflictingPromotion", "$token", 1),
                    lambda result: (result, None))

        closures = paths["src/LocalClosureParameters.php"].as_uri()
        for name, cursor, old, new_name in (
            ("closed_closure_captured_parameter_rename",
             at("LocalClosureParameters", "=> $value", len("=> $")), "value", "quantity"),
            ("closed_closure_alias_argument_rename",
             at("LocalClosureParameters", "value: 4"), "value", "quantity"),
            ("closed_arrow_argument_rename",
             at("LocalClosureParameters", "index: 1"), "index", "item"),
            ("immediately_invoked_arrow_argument_rename",
             at("LocalClosureParameters", "direct: 3"), "direct", "operand"),
        ):
            expected = sources[closures].replace(f"${old}", f"${new_name}").replace(f"{old}:", f"{new_name}:")
            await probe(name, "renameProvider", "textDocument/rename", {**cursor, "newName": new_name},
                        lambda edit: edit_result(edit, {closures: expected}))
        await open_file("LocalClosureParameters")
        closure_label = at("LocalClosureParameters", "value: 4")
        selection = closure_label["position"]
        await probe("open_closure_argument_prepare_range", "renameProvider", "textDocument/prepareRename",
                    closure_label, lambda result: (result, {"placeholder": "value", "range": {
                        "start": selection,
                        "end": {**selection, "character": selection["character"] + len("value")},
                    }}))
        await probe("open_arrow_parameter_declaration_rename", "renameProvider", "textDocument/rename",
                    {**at("LocalClosureParameters", "int $index", len("int $")), "newName": "item"},
                    lambda edit: edit_result(edit, {
                        closures: sources[closures].replace("$index", "$item").replace("index:", "item:"),
                    }))
        for name in ("returned", "unpacked", "ambiguous", "globalInput"):
            await probe(f"unsafe_closure_{name}_parameter_cannot_prepare", "renameProvider",
                        "textDocument/prepareRename", at("UnsafeClosureParameters", f"${name}", 1),
                        lambda result: (result, None))

        group = {
            "RenameContract": ("$value",),
            "RenameImplementation": ("$amount",),
            "RenameOverride": ("$units", "amount:"),
            "RenameContractCalls": ("amount:", "units:"),
        }
        group_edits = {}
        for file, names in group.items():
            uri = paths[f"src/{file}.php"].as_uri()
            rewritten = sources[uri]
            for name in names:
                rewritten = rewritten.replace(name, "$quantity" if name.startswith("$") else "quantity:")
            group_edits[uri] = rewritten
        for name, cursor in (
            ("interface_parameter_updates_override_group", at("RenameContract", "int $value):", len("int $"))),
            ("named_argument_updates_override_group", at("RenameContractCalls", "units: 4")),
            ("interface_typed_call_implementation_label_rename", at("RenameContractCalls", "amount: 3")),
        ):
            await probe(name, "renameProvider", "textDocument/rename", {**cursor, "newName": "quantity"},
                        lambda edit: edit_result(edit, group_edits))
        label_cursor = at("RenameContractCalls", "amount: 3")
        selection = label_cursor["position"]
        await probe("interface_typed_label_prepare_range", "renameProvider", "textDocument/prepareRename",
                    label_cursor, lambda result: (result, {"placeholder": "amount", "range": {
                        "start": selection,
                        "end": {**selection, "character": selection["character"] + len("amount")},
                    }}))
        await probe("interface_typed_label_conflicting_slots", "renameProvider", "textDocument/prepareRename",
                    at("AmbiguousContract", "weight: 3"), lambda result: (result, None))
        await open_file("RenameContractCalls")
        await probe("open_interface_typed_implementation_label_rename", "renameProvider", "textDocument/rename",
                    {**label_cursor, "newName": "quantity"}, lambda edit: edit_result(edit, group_edits))

        unpack_calls = paths["src/UnpackCalls.php"].as_uri()
        unpack_provider = paths["src/UnpackProvider.php"].as_uri()
        escaped_key = r"pre\x63ision"
        unpack_cursor = at("UnpackCalls", escaped_key, 3)
        original_key = position(sources[unpack_calls], escaped_key)
        key_range = {"start": original_key, "end": {
            **original_key, "character": original_key["character"] + len(escaped_key),
        }}
        provider_label = "$precision"
        provider_start = sources[unpack_provider].index(provider_label)
        provider_range = {
            "start": position_at(sources[unpack_provider], provider_start),
            "end": position_at(sources[unpack_provider], provider_start + len(provider_label)),
        }
        await probe("closed_unpacked_key_definition", "definitionProvider", "textDocument/definition", unpack_cursor,
                    lambda result: (locations(result), [location_key(unpack_provider, provider_range)]))
        await probe("closed_escaped_unpacked_key_prepare_range", "renameProvider", "textDocument/prepareRename",
                    unpack_cursor, lambda result: (result, {"range": key_range, "placeholder": "precision"}))
        unpack_edits = {
            unpack_provider: sources[unpack_provider].replace("$precision", "$factor"),
            unpack_calls: sources[unpack_calls].replace("'precision'", "'factor'").replace(escaped_key, "factor"),
        }
        rename_unpack = {**unpack_cursor, "newName": "factor"}
        await probe("closed_unpacked_key_rename", "renameProvider", "textDocument/rename",
                    rename_unpack, lambda edit: edit_result(edit, unpack_edits))
        await probe("mixed_unpacked_key_rename", "renameProvider", "textDocument/rename",
                    {**at("UnpackCalls", "'precision' => 11", 1), "newName": "factor"},
                    lambda edit: edit_result(edit, unpack_edits))
        await open_file("UnpackCalls")
        await probe("open_unpacked_key_rename", "renameProvider", "textDocument/rename",
                    rename_unpack, lambda edit: edit_result(edit, unpack_edits))
        await probe("unpacked_closure_key_rename", "renameProvider", "textDocument/rename",
                    {**at("UnpackCalls", "'item'", 1), "newName": "element"},
                    lambda edit: edit_result(edit, {unpack_calls: sources[unpack_calls].replace("$item", "$element")
                                                    .replace("'item'", "'element'")}))
        await probe("duplicate_unpacked_keys_rename_together", "renameProvider", "textDocument/rename",
                    {**at("UnpackCalls", "'units' => 7", 1), "newName": "quantity"},
                    lambda edit: edit_result(edit, {
                        unpack_provider: sources[unpack_provider].replace("$units", "$quantity"),
                        unpack_calls: sources[unpack_calls].replace("'units'", "'quantity'"),
                    }))
        await open_file("UnpackProvider")
        await probe("shared_unpacked_key_cannot_prepare", "renameProvider", "textDocument/prepareRename",
                    at("UnpackProvider", "int $width", len("int $")), lambda result: (result, None))

        shared_provider = paths["src/SharedForwardingProvider.php"].as_uri()
        shared_caller = paths["src/SharedForwardingCalls.php"].as_uri()
        shared_key = r"wi\x64th"
        shared_cursor = at("SharedForwardingCalls", shared_key, 3)
        shared_target = target("SharedForwardingProvider", "int $width", "$width")
        shared_reference = target("SharedForwardingCalls", shared_key, shared_key)
        shared_rename = {**shared_cursor, "newName": "breadth"}
        shared_edits = {
            shared_provider: sources[shared_provider].replace("$width", "$breadth"),
            shared_caller: sources[shared_caller].replace(shared_key, "breadth"),
        }
        await probe("closed_shared_forwarding_definition", "definitionProvider", "textDocument/definition",
                    shared_cursor, lambda result: (locations(result), [shared_target]))
        await probe("shared_forwarding_reference_once", "referencesProvider", "textDocument/references",
                    {**at("SharedForwardingProvider", "int $width", len("int $")),
                     "context": {"includeDeclaration": False}},
                    lambda result: (sorted(locations(result)), sorted([
                        shared_reference,
                        target("SharedForwardingProvider", "return $width", "$width"),
                    ])))
        await probe("closed_shared_forwarding_rename", "renameProvider", "textDocument/rename",
                    shared_rename, lambda edit: edit_result(edit, shared_edits))
        await open_file("SharedForwardingCalls")
        await probe("open_shared_forwarding_rename", "renameProvider", "textDocument/rename",
                    shared_rename, lambda edit: edit_result(edit, shared_edits))
        await probe("competing_shared_forwarding_has_no_unique_definition", "definitionProvider",
                    "textDocument/definition", at("SharedForwardingCalls", "'other'", 1),
                    lambda result: (locations(result), []))
        for test, spelling in (("competing_shared_array_blocks_rename", "other"),
                               ("observed_shared_array_blocks_rename", "height")):
            await probe(test, "renameProvider", "textDocument/prepareRename",
                        at("SharedForwardingProvider", f"int ${spelling}", len("int $")),
                        lambda result: (result, None))
        await open_file("ForwardingOverride")
        await update_text("ForwardingOverride",
                          "<?php namespace App; function call_user_func_array($callback, $args) {}\n", 2)
        await probe("shadowed_shared_forwarding_blocks_rename", "renameProvider", "textDocument/prepareRename",
                    at("SharedForwardingProvider", "int $width", len("int $")),
                    lambda result: (result, None))

        branch_provider = paths["src/BranchForwardingProvider.php"].as_uri()
        branch_caller = paths["src/BranchForwardingCalls.php"].as_uri()
        branch_spelling = r"bran\x63hWidth"
        branch_target = target("BranchForwardingProvider", "int $branchWidth", "$branchWidth")
        for name, marker in (("branch_copy", branch_spelling), ("branch_local", "branchWidth' => 29"),
                             ("terminal_arm", "branchWidth' => 13"), ("continuation", "branchWidth' => 23")):
            await probe(f"{name}_shared_array_definition", "definitionProvider", "textDocument/definition",
                        at("BranchForwardingCalls", marker, 2),
                        lambda result: (locations(result), [branch_target]))
        await probe("branch_array_origins_references", "referencesProvider", "textDocument/references",
                    {**at("BranchForwardingProvider", "int $branchWidth", len("int $")),
                     "context": {"includeDeclaration": False}},
                    lambda result: (sorted(locations(result)), sorted([
                        target("BranchForwardingCalls", branch_spelling, branch_spelling),
                        *[target("BranchForwardingCalls", f"branchWidth' => {value}", "branchWidth")
                          for value in (29, 13, 23)],
                        target("BranchForwardingProvider", "return $branchWidth", "$branchWidth"),
                    ])))
        branch_rename = {**at("BranchForwardingCalls", branch_spelling, 2), "newName": "breadth"}
        branch_edits = {
            branch_provider: sources[branch_provider].replace("$branchWidth", "$breadth"),
            branch_caller: sources[branch_caller].replace(branch_spelling, "breadth")
            .replace("'branchWidth'", "'breadth'"),
        }
        await probe("joined_array_origins_rename", "renameProvider", "textDocument/rename",
                    branch_rename, lambda edit: edit_result(edit, branch_edits))
        await open_file("BranchForwardingCalls")
        await probe("open_joined_array_origins_rename", "renameProvider", "textDocument/rename",
                    branch_rename, lambda edit: edit_result(edit, branch_edits))
        for case, parameter in (("missing_array_origin", "maybeSize"), ("branch_array_mutation", "mutatedLength"),
                                ("observed_branch_array", "observedCode"), ("forwarded_compact", "observedSymbol"),
                                ("forwarded_extract", "mutatedSymbol"), ("competing_branch_targets", "branchUnits")):
            await probe(f"{case}_blocks_rename", "renameProvider", "textDocument/prepareRename",
                        at("BranchForwardingProvider", f"int ${parameter}", len("int $")),
                        lambda result: (result, None))

        await probe("contract_method_implementations", "implementationProvider", "textDocument/implementation",
                    at("Contract", "function run", len("function ")),
                    lambda result: (sorted(locations(result)), sorted([
                        target("Direct", "function run", "run"),
                        target("Provider", "function execute", "execute"),
                        target("Existing", "function run", "run"),
                    ])))
        await probe("override_declaration", "declarationProvider", "textDocument/declaration",
                    at("Direct", "function run", len("function ")),
                    lambda result: (locations(result), [target("Contract", "function run", "run")]))

        item = await probe("type_hierarchy_prepare", "typeHierarchyProvider", "textDocument/prepareTypeHierarchy",
                           at("Base", "class Base", len("class ")),
                           lambda result: (locations(result), [target("Base", "class Base", "Base")]))
        if isinstance(item, list) and len(item) == 1:
            for direction, expected in (
                ("supertypes", [target("Contract", "interface Contract", "Contract")]),
                ("subtypes", [target(name, f"class {name}", name) for name in ("Worker", "Direct")]),
            ):
                await probe(f"type_hierarchy_{direction}", "typeHierarchyProvider", f"typeHierarchy/{direction}",
                            {"item": item[0]}, lambda result: (sorted(locations(result)), sorted(expected)))
        else:
            for direction in ("supertypes", "subtypes"):
                checks[f"type_hierarchy_{direction}"] = {"status": "prepare_unavailable"}

        contract_item = await probe(
            "type_hierarchy_from_closed_reference", "typeHierarchyProvider", "textDocument/prepareTypeHierarchy",
            at("Base", "implements Contract", len("implements ")),
            lambda result: (
                [(entry["name"], entry["range"]) for entry in result or []],
                [("Contract", {"start": {"line": 2, "character": 0},
                               "end": {"line": 4, "character": 1}})],
            ),
        )

        async def action(name, file, needle, kind, expected, diagnostic=None):
            query = at(file, needle)
            point = query.pop("position")
            context = {"only": [kind], "diagnostics": [] if diagnostic is None else [diagnostic]}

            def verify(result):
                candidates = []
                for item in result or []:
                    if item.get("edit"):
                        actual, _ = edit_result(item["edit"], expected)
                        candidates.append(actual)
                return expected if expected in candidates else candidates, expected

            await probe(name, "codeActionProvider", "textDocument/codeAction", {
                **query, "range": {"start": point, "end": point}, "context": context,
            }, verify)

        missing = paths["src/Missing.php"].as_uri()
        generated = ("    public function run(): void\n    {\n"
                     "        throw new \\LogicException('Not implemented');\n    }\n")
        await action("implement_abstract_methods", "Missing", "Missing implements", "refactor.rewrite",
                     {missing: sources[missing].replace("}\n", generated + "}\n")})
        worker_action = at("Worker", "class Worker", len("class "))
        point = worker_action.pop("position")
        await probe("trait_alias_already_implements_contract", "codeActionProvider", "textDocument/codeAction",
                    {**worker_action, "range": {"start": point, "end": point},
                     "context": {"only": ["refactor.rewrite"], "diagnostics": []}},
                    lambda result: ([item["title"] for item in (result or [])
                                     if "function run(" in edit_result(item.get("edit"), {})[0].get(worker, "")],
                                    []))
        doc = ("/**\n * describe\n * @param int $id\n * @return \\App\\Original\n"
               " * @throws \\InvalidArgumentException\n */\n")
        await action("generate_phpdoc", "Describe", "function describe", "refactor.rewrite",
                     {describe: sources[describe].replace("#[Example]", doc + "#[Example]")})

        create = paths["src/Create.php"].as_uri()
        diagnostic_start = position(sources[create], "Original")
        diagnostic = {"range": {"start": diagnostic_start,
                                "end": {**diagnostic_start, "character": diagnostic_start["character"] + 8}},
                      "message": "Undefined class Main\\Original", "severity": 2}
        await action("import_quickfix", "Create", "Original", "quickfix",
                     {create: sources[create].replace("namespace Main;\n", "namespace Main;\nuse App\\Original;\n\n")},
                     diagnostic)

        async def formatting(name, file, expected, selection=None):
            uri = paths["src/" + file + ".php"].as_uri()
            before = sources[uri]
            params = {"textDocument": {"uri": uri}, "options": {"tabSize": 4, "insertSpaces": True}}
            method = "textDocument/formatting"
            capability = "documentFormattingProvider"
            if selection is not None:
                method = "textDocument/rangeFormatting"
                capability = "documentRangeFormattingProvider"
                start, end = selection
                params["range"] = {"start": position_at(before, start), "end": position_at(before, end)}

            def verify(edits):
                for edit in edits or []:
                    if selection is not None:
                        region = edit["range"]
                        if not start <= offset_at(before, region["start"]) <= offset_at(before, region["end"]) <= end:
                            raise ValueError("Formatting edit crosses the requested selection")
                actual = apply_workspace_edit({"changes": {uri: edits or []}}, sources)[uri]
                return actual, expected

            await probe(name, capability, method, params, verify)

        if isinstance(item, list) and len(item) == 1 and isinstance(contract_item, list) and len(contract_item) == 1:
            await open_file("Direct")
            direct = paths["src/Direct.php"].as_uri()
            await update_text("Direct", sources[direct].replace("extends Base", "implements Contract"), 2)
            for label, parent, names in (
                ("old_parent", item[0], ["Worker"]),
                ("new_parent", contract_item[0], ["Adopted", "Base", "Direct", "Missing"]),
            ):
                await probe("type_hierarchy_after_edit_" + label, "typeHierarchyProvider", "typeHierarchy/subtypes",
                            {"item": parent},
                            lambda result: (sorted(entry["name"] for entry in result or []), names))
        else:
            for label in ("old_parent", "new_parent"):
                checks["type_hierarchy_after_edit_" + label] = {"status": "prepare_unavailable"}

        await open_file("Template")
        await formatting("mixed_document_formatting", "Template", FORMATTED_TEMPLATE)
        await update_text("Template", FORMATTED_TEMPLATE, 2)
        await formatting("mixed_document_formatting_idempotence", "Template", FORMATTED_TEMPLATE)

        await open_file("Selected")
        current = RANGE_TEMPLATE
        for version, (language, unformatted, formatted) in enumerate((
            ("css", "color:red;", "color: red;"),
            ("javascript", "const  selected={value:1};", "const selected = { value: 1 };"),
        ), 2):
            start = current.index(unformatted)
            expected = current.replace(unformatted, formatted)
            await formatting(f"{language}_range_formatting", "Selected", expected,
                             (start, start + len(unformatted)))
            await update_text("Selected", expected, version)
            await formatting(f"{language}_range_formatting_idempotence", "Selected", expected,
                             (start, start + len(formatted)))
            current = expected

        await open_file("ComputedEcho")
        current = COMPUTED_ECHO_TEMPLATE
        for version, (language, before, after) in enumerate((
            ("javascript", "const  chosen=<?= (0x10 + 0b10) * 3 ?>+1;",
             "const chosen = <?= (0x10 + 0b10) * 3 ?> + 1;"),
            ("css", r"""color:<?= ('r' . "\x65d") ?>;""",
             r"""color: <?= ('r' . "\x65d") ?>;"""),
        ), 2):
            start = current.index(before)
            expected = current.replace(before, after)
            await formatting(f"{language}_constant_echo_range", "ComputedEcho", expected,
                             (start, start + len(before)))
            await update_text("ComputedEcho", expected, version)
            await formatting(f"{language}_constant_echo_range_idempotence", "ComputedEcho", expected,
                             (start, start + len(after)))
            current = expected

        await open_file("InterpolatedTemplate")
        interpolated = paths["src/InterpolatedTemplate.php"].as_uri()

        async def interpolated_completion(name, needle, item, before, after):
            def verify(response):
                matches = response.get("items", []) if isinstance(response, dict) else response or []
                match = next((entry for entry in matches if entry["label"] == item), None)
                source = sources[interpolated]
                if before is None:
                    return match is None, True
                actual = (apply_workspace_edit({"changes": {interpolated: [match["textEdit"]]}},
                                               sources)[interpolated] if match else source)
                return actual, source.replace(before, after, 1)

            await probe(name, "completionProvider", "textDocument/completion",
                        at("InterpolatedTemplate", needle, len(needle)), verify)

        for query, needle, label, word, replacement in (
            ("css_value", "'gr' ?>i", "grid", "iOld", "id"),
            ("javascript_member", "?>Sel", "querySelector", "SelOld", "Selector"),
            ("dom_selector", "'a' ?>r", "card", "rOld", "rd"),
        ):
            await interpolated_completion("constant_echo_" + query, needle, label, word, replacement)

        panel = target("InterpolatedTemplate", 'id="panel"', "panel")
        for context, needle, cursor in (
            ("css_before", "#pa<?=", 2),
            ("css_after", "'n' ?>el {", 7),
            ("dom_before", "'pa<?=", 2),
            ("dom_after", "'n' ?>el');", 7),
        ):
            await probe("constant_echo_definition_" + context, "definitionProvider", "textDocument/definition",
                        at("InterpolatedTemplate", needle, cursor),
                        lambda result: (locations(result), [panel]))

        before = "color:<?= ('r' . 'ed') ?>"
        after = "color: <?= ('r' . 'ed') ?>"
        start = INTERPOLATED_TEMPLATE.index(before)
        updated = INTERPOLATED_TEMPLATE.replace(before, after, 1)
        await formatting("constant_echo_inline_style_range", "InterpolatedTemplate", updated,
                         (start, start + len(before)))
        await update_text("InterpolatedTemplate", updated, 2)
        await formatting("constant_echo_inline_style_range_idempotence", "InterpolatedTemplate", updated,
                         (start, start + len(after)))
        incomplete = updated.replace("<?= 'query' ?>", "<?= $method ?>").replace("rOld');\r\n</script>\r\n", "r")
        await update_text("InterpolatedTemplate", incomplete, 3)
        await interpolated_completion("constant_echo_dynamic_member", "?>Sel", "querySelector", None, None)
        await interpolated_completion("constant_echo_incomplete_selector", "'a' ?>r", "card", "?>r", "?>rd")

        await open_file("RenderedAttributes")
        attributes = paths["src/RenderedAttributes.php"].as_uri()

        async def projected_attribute_targets(phase, identifier, css_class, markup_id, markup_class):
            expected = (target("RenderedAttributes", 'id="' + markup_id, markup_id),
                        target("RenderedAttributes", 'class="' + markup_class, markup_class))
            for kind, css, js, location in (
                ("id", f"#{identifier}", f"getElementById('{identifier}')", expected[0]),
                ("class", f".{css_class}", f"querySelector('.{css_class}')", expected[1]),
            ):
                for syntax, needle, within in (("css", css, 2), ("js", js, js.index("'") + 2)):
                    await probe(f"projected_attribute_{phase}_{syntax}_{kind}", "definitionProvider",
                                "textDocument/definition", at("RenderedAttributes", needle, within),
                                lambda result: (locations(result), [location]))

        async def projected_attribute_completion(phase, needle, within, label, rewritten):
            def verify(result):
                items = result.get("items", []) if isinstance(result, dict) else result or []
                match = next((item for item in items if item["label"] == label), None)
                actual = (apply_workspace_edit({"changes": {attributes: [match["textEdit"]]}}, sources)
                          if match else sources)
                return actual[attributes], sources[attributes].replace(needle, rewritten, 1)

            await probe("projected_attribute_completion_" + phase, "completionProvider", "textDocument/completion",
                        at("RenderedAttributes", needle, within), verify)

        visible, card = "vi<?= 's' ?>ible", "ca<?= 'r' ?>d"
        hidden, archived = "hi<?= 'dd' ?>en", "ar<?= 'chi' ?>ved"
        await projected_attribute_targets("saved", "visible", "card", visible, card)
        for syntax, needle, within in (("css", ".second", 2), ("js", "querySelector('.second')", 18)):
            second = target("RenderedAttributes", "'first second'", "second")
            await probe("projected_attribute_class_list_" + syntax, "definitionProvider", "textDocument/definition",
                        at("RenderedAttributes", needle, within), lambda result: (locations(result), [second]))
        await projected_attribute_completion("saved_css", "#viOld", 3, "#visible", "#visible")
        await projected_attribute_completion("saved_js", "'.caOld'", 4, "card", "'.card'")

        await update_text("RenderedAttributes", sources[attributes].replace(visible, hidden).replace(card, archived), 2)
        await projected_attribute_targets("unsaved", "hidden", "archived", hidden, archived)
        for label, needle, within in (
            ("old_css", "#visible", 2),
            ("old_js", "querySelector('.card')", 18),
            ("dynamic_css", ".dynamic", 2),
            ("dynamic_js", "querySelector('.dynamic')", 18),
        ):
            await probe("projected_attribute_absent_" + label, "definitionProvider", "textDocument/definition",
                        at("RenderedAttributes", needle, within), lambda result: (locations(result), []))
        await projected_attribute_completion("unsaved_css", "#hiOld", 3, "#hidden", "#hidden")
        await projected_attribute_completion("unsaved_js", "'.arOld'", 4, "archived", "'.archived'")
        assert paths["src/RenderedAttributes.php"].read_bytes() == RENDERED_ATTRIBUTES_TEMPLATE.encode()

        await session.notify("workspace/didChangeConfiguration", {
            "settings": {**options, "formattingLayout": True},
        })
        await open_file("StructuredPhp")
        await formatting("structured_php_layout", "StructuredPhp", FORMATTED_STRUCTURED_PHP)
        await update_text("StructuredPhp", FORMATTED_STRUCTURED_PHP, 2)
        await formatting("structured_php_layout_idempotence", "StructuredPhp", FORMATTED_STRUCTURED_PHP)

        await open_file("RangeControl")
        header = "if (true &&\r\nfalse)"
        formatted_header = "if (\r\n        true &&\r\n        false\r\n    )"
        start = RANGE_CONTROL.index(header)
        expected = RANGE_CONTROL.replace(header, formatted_header)
        await formatting("control_header_range_layout", "RangeControl", expected,
                         (start, start + len(header)))
        await update_text("RangeControl", expected, 2)
        await formatting("control_header_range_layout_idempotence", "RangeControl", expected,
                         (start, start + len(formatted_header)))

        await open_file("BooleanLayout")
        await formatting("boolean_operator_layout", "BooleanLayout", FORMATTED_BOOLEAN_LAYOUT)
        await update_text("BooleanLayout", FORMATTED_BOOLEAN_LAYOUT, 2)
        await formatting("boolean_operator_layout_idempotence", "BooleanLayout", FORMATTED_BOOLEAN_LAYOUT)

        await open_file("BooleanRange")
        before, after = "true &&\r\n    false", "true\r\n    && false"
        start = BOOLEAN_RANGE.index(before)
        await formatting("boolean_operator_clipped_range", "BooleanRange", BOOLEAN_RANGE,
                         (start, start + len("true &&")))
        expected = BOOLEAN_RANGE.replace(before, after, 1)
        await formatting("boolean_operator_full_range", "BooleanRange", expected,
                         (start, start + len(before)))
        await update_text("BooleanRange", expected, 2)
        await formatting("boolean_operator_range_idempotence", "BooleanRange", expected,
                         (start, start + len(after)))
    return {"command": command, "identity": command_identity(command, command_version),
            "license_mode": license_mode, "advertised_capabilities": advertised, "checks": checks}


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--command", required=True)
    parser.add_argument("--command-version", help="version or build identifier")
    parser.add_argument("--license-mode", default="unverified", help="record the server's known license state")
    parser.add_argument("--require-clean", action="store_true", help="fail on a skipped or incorrect probe")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="lsp-edit-correctness-") as directory:
        result = await measure(args.command, Path(directory).resolve(), args.license_mode, args.command_version)
    print(json.dumps(result))
    return int(args.require_clean and any(check["status"] != "pass" for check in result["checks"].values()))


if __name__ == "__main__":
    raise SystemExit(asyncio.run(main()))

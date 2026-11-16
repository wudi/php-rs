"""Framework probes for the stdio LSP benchmark."""
from dataclasses import dataclass
import re
from typing import Callable


@dataclass(frozen=True)
class Probe:
    name: str
    method: str
    params: dict
    matches: Callable[[object], bool]


def position_at(source, offset):
    line = source.count("\n", 0, offset)
    start = source.rfind("\n", 0, offset) + 1
    return {"line": line, "character": len(source[start:offset].encode("utf-16-le")) // 2}


def position(source, needle, within=0):
    return position_at(source, source.index(needle) + within)


def location(path, source, needle, symbol):
    match = re.search(r"(?<!\w)" + re.escape(symbol) + r"(?!\w)", needle)
    if match is None:
        raise ValueError(f"Missing symbol {symbol!r} in target anchor {needle!r}")
    start = position(source, needle, match.start())
    size = len(symbol.encode("utf-16-le")) // 2
    return path.as_uri(), start, {**start, "character": start["character"] + size}


def request(path, source, needle, within=0):
    return {"textDocument": {"uri": path.as_uri()}, "position": position(source, needle, within)}


def locations_match(result, targets, exact=False, single=False):
    items = [result] if isinstance(result, dict) else result or []
    if single and len(items) != 1:
        return False
    results = [(item.get("uri", item.get("targetUri")),
                item.get("targetSelectionRange", item.get("range"))) for item in items]

    def point(pos):
        return pos["line"], pos["character"]

    for uri, start, end in targets:
        if not any(
            candidate == uri and selected and (
                selected["start"] == start and selected["end"] == end if exact else
                point(selected["start"]) <= point(start) and point(end) <= point(selected["end"])
            ) for candidate, selected in results
        ):
            return False
    return True


def hover_text(result):
    contents = (result or {}).get("contents", [])
    if not isinstance(contents, list):
        contents = [contents]
    return "\n".join(item.get("value", "") if isinstance(item, dict) else str(item) for item in contents)


def hover_type_matches(result, name, expected):
    text = hover_text(result).replace("`", "").replace("\\Bench\\", "Bench\\")
    return any(re.search(r"(?:^|\s)" + re.escape(expected + " $" + name) + r"\b", line)
               for line in text.splitlines())


def definition(name, params, *targets, exact=False, single=False):
    return Probe(name, "textDocument/definition", params,
                 lambda result: locations_match(result, targets, exact, single))


def references(name, params, *targets):
    return Probe(name, "textDocument/references",
                 {**params, "context": {"includeDeclaration": False}},
                 lambda result: locations_match(result, targets, exact=True))


def hints(name, path, text, expected):
    params = {"textDocument": {"uri": path.as_uri()}, "range": {
        "start": {"line": 0, "character": 0},
        "end": {"line": len(text.splitlines()) - 1, "character": 0},
    }}

    def matches(items):
        labels = []
        for item in items or []:
            label = item.get("label", "")
            if isinstance(label, list):
                label = "".join(part.get("value", "") for part in label)
            labels.append(label.strip())
        return all(label in labels for label in expected)

    return Probe(name, "textDocument/inlayHint", params, matches)


def laravel(root, workspace):
    path = workspace / "editor.php"
    source = r"""<?php
namespace Bench;
use Illuminate\Database\Eloquent\Collection;
use Bench\Billing as BillingApi;
class Label extends \Illuminate\Database\Eloquent\Model {}
class User extends \Illuminate\Database\Eloquent\Model {
    public function label(): Label { return new Label(); }
    public function department(): string { return 'engineering'; }
}
/**
 * @template Item of \Illuminate\Database\Eloquent\Model
 * @extends Collection<int, Item>
 */
class Users extends Collection {}
/** @param Users<User> $users */
function labels(Users $users) {
    $mapped = $users->map(callback: fn ($user) => $user->label());
    $first = $mapped->first();
    echo $first;
}

/** @param Users<User> $users */
function labelsWithSwitch(Users $users) {
    $selected = $users->map(function ($user) {
        switch (2) {
            case 1: return $user;
            default: $mapped = $user->label();
            case 3: break;
        }
        return $mapped;
    });
    $switchResult = $selected->first();
    echo $switchResult;
}

/**
 * @phpstan-template Value
 * @extends \Illuminate\Support\Collection
 * @phpstan-extends \Illuminate\Support\Collection<int, Value>
 */
class Values extends \Illuminate\Support\Collection {}
/**
 * @psalm-template Item
 * @psalm-extends Values<class-string<Item>>
 */
class ClassNames extends Values {}
/** @param ClassNames<User> $classes */
function instantiate(ClassNames $classes) {
    $instances = $classes->map(static fn ($class) => new $class());
    $instance = $instances->first();
    echo $instance;
}

/** @param \Illuminate\Support\Collection<string, User> $profiles */
function groupProfiles(\Illuminate\Support\Collection $profiles) {
    $groupedProfiles = $profiles->groupBy(fn ($profile) => $profile->department());
    $firstProfile = $groupedProfiles->first()?->first();
    echo $firstProfile;
    $byId = ProfileGroups::byId(...);
    $groupsById = $profiles->groupBy(groupBy: $byId, preserveKeys: true);
    $firstById = $groupsById->first()?->first();
    echo $groupsById, $firstById;
}

function invoice() {
    $receipt = BillingApi::charge(invoice: 42);
    $receipt->receiptId();
}
"""
    service = workspace / "Billing.php"
    service_source = r"""<?php
namespace Bench;
class Receipt {
    public function receiptId(): string { return 'receipt'; }
}
class Billing {
    public static function charge(int $invoice): Receipt { return new Receipt(); }
}
class ProfileGroups {
    public static function byId(User $profile): int { return 1; }
}
"""
    service.write_text(service_source, encoding="utf-8")
    closed = workspace / "billing-consumer.php"
    closed_source = r"<?php namespace Bench; \Bench\Billing::charge(4);"
    closed.write_text(closed_source, encoding="utf-8")
    charge_call = request(path, source, "::charge(invoice:", 2)
    charge = location(service, service_source, "function charge(", "charge")
    label = location(path, source, "class Label", "Label")
    callback = definition("map_callback_definition", request(path, source, "->label()", 2),
                          location(path, source, "function label(", "label"), single=True)
    return path, source, [
        callback,
        Probe("inherited_map_result", "textDocument/typeDefinition", request(path, source, "echo $first", 6),
              lambda result: locations_match(result, [label], single=True)),
        Probe("switch_map_result", "textDocument/typeDefinition",
              request(path, source, "echo $switchResult", 6),
              lambda result: locations_match(result, [label], single=True)),
        Probe("class_string_map_result", "textDocument/typeDefinition",
              request(path, source, "echo $instance", 6),
              lambda result: locations_match(
                  result, [location(path, source, "class User extends", "User")], single=True)),
        Probe("nested_group_by_result", "textDocument/typeDefinition",
              request(path, source, "echo $firstProfile", 6),
              lambda result: locations_match(
                  result, [location(path, source, "class User extends", "User")], single=True)),
        Probe("first_class_group_by_result", "textDocument/typeDefinition",
              request(path, source, "echo $groupsById, $firstById", len("echo $groupsById, $")),
              lambda result: locations_match(
                  result, [location(path, source, "class User extends", "User")], single=True)),
        Probe("first_class_group_by_keys", "textDocument/hover",
              request(path, source, "echo $groupsById", len("echo $")),
              lambda result: hover_type_matches(
                  result, "groupsById",
                  r"Illuminate\Support\Collection<int, Illuminate\Support\Collection<string, Bench\User>>")),
        hints("generic_map_hints", path, source, [
            r"Bench\User",
            r": Illuminate\Support\Collection<int, Bench\Label>|Bench\Users<Bench\Label>",
        ]),
        definition("declared_static_method", charge_call, charge, single=True),
        definition("declared_static_return_chain", request(path, source, "->receiptId()", 2),
                   location(service, service_source, "function receiptId(", "receiptId"), single=True),
        references("declared_static_closed_reference", charge_call,
                   location(closed, closed_source, "::charge(4)", "charge")),
        Probe("declared_static_completion", "textDocument/completion",
              request(path, source, "::charge(invoice:", len("::cha")),
              lambda result: any(item.get("label") == "charge"
                                 for item in ((result.get("items") if isinstance(result, dict)
                                               else result) or []))),
        Probe("declared_static_signature", "textDocument/signatureHelp",
              request(path, source, "::charge(invoice:", len("::charge(")),
              lambda result: any("int $invoice" in signature.get("label", "")
                                 for signature in (result or {}).get("signatures", []))),
    ]


def symfony(root, workspace):
    path = workspace / "editor.php"
    callback = r"""<?php
namespace Bench;
use Symfony\Component\TypeInfo\Type\CollectionType;
function probe(CollectionType $collection) {
    $collection->wrappedTypeIsSatisfiedBy(specification: fn ($item) => $item->isNullable());
}
"""
    source = callback + r"""
class User {
    public function label(): string { return 'label'; }
}
function deserialize(\Symfony\Component\Serializer\Serializer $serializer) {
    $decoded = $serializer->deserialize('{}', User::class, 'json');
    $decoded->label();
}
function read(\Symfony\Component\HttpFoundation\Request $request) {
    $stream = $request->getContent(asResource: true);
    echo $stream;
}
function service(\Symfony\Component\DependencyInjection\Container $container) {
    $found = $container->get(User::class);
    echo $found;
}
function update(\Symfony\Component\PropertyAccess\PropertyAccessor $accessor, User $user) {
    $payload = ['label' => 'before'];
    $accessor->setValue(objectOrArray: $payload, propertyPath: '[label]', value: 'after');
    echo $payload;
    $accessor->setValue($user, 'label', 'after');
    $user->label();
}
"""
    closed = workspace / "closed.php"
    closed.write_text(callback.replace("function probe(", "function closedProbe("), encoding="utf-8")
    external = root / "src/Symfony/Component/TypeInfo/Type.php"
    method = "isNullable"
    definition_target = location(external, external.read_text(encoding="utf-8"), "function isNullable(", method)
    callback_params = request(path, source, "->isNullable()", 2)
    return path, source, [
        definition("inherited_callback_definition", callback_params, definition_target, single=True),
        references("inherited_callback_closed_reference", callback_params,
                   location(closed, callback, "->isNullable", method)),
        definition("serializer_conditional_definition", request(path, source, "->label()", 2),
                   location(path, source, "function label(", "label"), single=True),
        Probe("request_boolean_return", "textDocument/hover", request(path, source, "echo $stream", 6),
              lambda result: hover_type_matches(result, "stream", "resource")),
        Probe("container_default_constant", "textDocument/hover", request(path, source, "echo $found", 6),
              lambda result: hover_type_matches(result, "found", r"Bench\User|object")),
        Probe("property_accessor_array_out", "textDocument/hover", request(path, source, "echo $payload", 6),
              lambda result: hover_type_matches(result, "payload", "array")),
        definition("property_accessor_object_out", request(path, source, "$user->label()", len("$user->")),
                   location(path, source, "function label(", "label"), single=True),
    ]


def wordpress(root, workspace):
    path = workspace / "editor.php"
    source = r"""<?php
namespace Bench;
use function get_post as lookup;
function inspect(\WP_Post $post) {
    '😀'; $post->to_array();
    lookup(1);
    echo $post;
}
function wipe(string $secret) {
    \ParagonIE_Sodium_Compat::memzero($secret);
    echo $secret;
}
"""
    closed = workspace / "closed.php"
    closed_source = r"<?php function inspect_closed(\WP_Post $post) { $post->to_array(); }"
    closed.write_text(closed_source, encoding="utf-8")
    post = root / "wp-includes/post.php"
    post_source = post.read_text(encoding="utf-8")
    post_class = root / "wp-includes/class-wp-post.php"
    class_source = post_class.read_text(encoding="utf-8")
    method = location(post_class, class_source, "function to_array(", "to_array")
    call = request(path, source, "->to_array()", 2)
    return path, source, [
        definition("core_method_definition", call, method, single=True),
        definition("imported_core_function", request(path, source, "lookup(1)", 1),
                   location(post, post_source, "function get_post(", "get_post"), single=True),
        references("core_method_closed_reference", call,
                   location(closed, closed_source, "->to_array()", "to_array")),
        Probe("core_method_completion", "textDocument/completion",
              request(path, source, "->to_array()", len("->to_")),
              lambda result: any(
                  item.get("label") == "to_array"
                  for item in ((result.get("items") if isinstance(result, dict) else result) or []))),
        Probe("core_method_hover", "textDocument/hover", call,
              lambda result: "function to_array(" in hover_text(result)),
        Probe("sodium_memzero_out", "textDocument/hover", request(path, source, "echo $secret", 6),
              lambda result: hover_type_matches(result, "secret", "?string")),
    ]


def recovery(root, workspace, kind, middle=False):
    cases = {
        "laravel": (r"Illuminate\Support\Collection", "chunkWhile",
                    "src/Illuminate/Collections/Collection.php", ""),
        "symfony": (r"Symfony\Component\HttpFoundation\Request", "getContent",
                    "src/Symfony/Component/HttpFoundation/Request.php", "("),
        "wordpress": ("WP_Post", "to_array", "wp-includes/class-wp-post.php", ""),
    }
    class_name, method, filename, tail = cases[kind]
    path = workspace / "editor.php"
    text = rf"""<?php
namespace Bench;
class Editor {{
    public function edit(\{class_name} $value) {{
        """
    if middle:
        if kind == "symfony":
            problem = "$copy = $value"
            call = f"return $copy->{method}();"
        elif kind == "laravel":
            problem = "$copy = $value;\n        $invalid = ;"
            call = f"return $copy->{method}(fn () => true);"
        else:
            problem = "$copy = $value;\n        echo broken(,\n            1\n        );"
            call = f"return $copy->{method}();"
        text += f"{problem}\n        {call}\n    }}\n}}\n"
        arguments = "fn () => true" if kind == "laravel" else ""
        text += rf"""
$unfinished = strlen(
    'open'
function recovered(\{class_name} $later) {{
    return $later->{method}({arguments});
}}
function invokeRecovered(\{class_name} $value) {{ return recovered($value); }}
"""
    else:
        text += f"$copy = $value;\n        $copy->{method}{tail}"
    target = root / filename
    expected = location(target, target.read_text(encoding="utf-8"), f"function {method}(", method)
    member = request(path, text, f"->{method}", 2)
    probes = [
        definition("unfinished_member_definition", member, expected, single=True),
        Probe("unfinished_member_hover", "textDocument/hover", member,
              lambda result: re.search(rf"\b{method}\s*\(", hover_text(result)) is not None),
    ]
    if kind == "symfony":
        probes.append(Probe("unfinished_call_signature", "textDocument/signatureHelp",
                            request(path, text, f"->{method}(", len(f"->{method}(")),
                            lambda result: any("$asResource" in signature.get("label", "")
                                               for signature in (result or {}).get("signatures", []))))
    if middle:
        recovered = location(path, text, "function recovered(", "recovered")
        probes.append(definition("declaration_after_unclosed_call",
                                 request(path, text, "return recovered($value)", len("return ")),
                                 recovered, exact=True, single=True))
        probes.append(definition("member_after_unclosed_call",
                                 request(path, text, f"$later->{method}", len("$later->")),
                                 expected, single=True))

        def outline_matches(result):
            names = result or []
            if not any(entry.get("name") == "recovered" for entry in names):
                return False
            for entry in names:
                if entry.get("name") == "Editor" and any(
                    child.get("name") == "edit" for child in entry.get("children", [])
                ):
                    return True
            return any(entry.get("name") == "edit"
                       and entry.get("containerName", "").rsplit("\\", 1)[-1] == "Editor"
                       for entry in names)

        probes.append(Probe("recovered_document_outline", "textDocument/documentSymbol",
                            {"textDocument": {"uri": path.as_uri()}}, outline_matches))
    return path, text, probes


def composer(root, workspace):
    path = workspace / "editor.php"
    source = r"""<?php
function check(
    \Nette\ArgumentOutOfRangeException $argument,
    \Nette\InvalidStateException $state,
    \Nette\Utils\AssertionException $assertion,
    \Nette\Utils\ProcessTimeoutException $timeout,
): void {}
\Symfony\Component\String\u('text');
\trigger_deprecation('app', '1.0', 'Deprecated');
"""
    probes = []
    for name, file in (
        ("ArgumentOutOfRangeException", "nette/utils/src/exceptions.php"),
        ("InvalidStateException", "nette/utils/src/exceptions.php"),
        ("AssertionException", "nette/utils/src/Utils/exceptions.php"),
        ("ProcessTimeoutException", "nette/utils/src/Utils/exceptions.php"),
    ):
        target = root / "vendor" / file
        probes.append(definition(name, request(path, source, name, 1),
                                location(target, target.read_text(encoding="utf-8"), f"class {name}", name),
                                single=True))
    for name, file in (
        ("u", "symfony/string/Resources/functions.php"),
        ("trigger_deprecation", "symfony/deprecation-contracts/function.php"),
    ):
        target = root / "vendor" / file
        probes.append(definition(name, request(path, source, f"{name}(", 0),
                                location(target, target.read_text(encoding="utf-8"), f"function {name}(", name),
                                single=True))
    return path, source, probes


WORKLOADS = {"laravel": laravel, "symfony": symfony, "wordpress": wordpress}

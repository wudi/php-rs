# php-analyzer feature guide

php-analyzer analyzes PHP source and serves editor requests over LSP 3.17. The
editor supplies the open buffer, so navigation and diagnostics can reflect
unsaved edits. Workspace searches also use indexed files on disk. The
[language server guide](php-analyzer.md) covers installation and configuration.
Try each code example in its own workspace for the results described here.

- [Completion, hover and signatures](#completion-hover-and-signatures)
- [Navigation and symbols](#navigation-and-symbols)
- [Call and type hierarchy](#call-and-type-hierarchy)
- [Rename and refactoring](#rename-and-refactoring)
- [Diagnostics and quick fixes](#diagnostics-and-quick-fixes)
- [PHPDoc and type inference](#phpdoc-and-type-inference)
- [Workspace metadata](#workspace-metadata)
- [Formatting](#formatting)
- [PHP templates, HTML, CSS and JavaScript](#php-templates-html-css-and-javascript)
- [Editor views and debugger integration](#editor-views-and-debugger-integration)
- [Workspace and client lifecycle](#workspace-and-client-lifecycle)

## Completion, hover and signatures

| Feature | How to use it |
|---|---|
| Symbol completion | Complete variables, superglobals, functions, constants, class-like names, namespaces and keywords. Search by prefix or camel-case and underscore initials where supported. |
| Type and import completion | Complete names in type declarations, imports, construction expressions and attributes. Selecting a class from another namespace can insert a matching `use` statement. |
| Instance members | After `->` or `?->`, complete properties and methods using the receiver's type. The server checks visibility in the current class scope. |
| Static members | After `::`, complete methods, constants, enum cases and static properties. Completion after `Class::$` replaces the full written property token. An instance method is eligible in a compatible bound `$this` scope. |
| Inherited and documented members | Complete inherited members, composed trait aliases, and members described by `@method`, `@property`, `@property-read`, `@property-write` and `@mixin`. Generic annotations can specialize the result. |
| Named arguments | Complete available parameter names for functions, methods, constructors and attributes. Already supplied names are excluded. Completing an existing label can reuse its colon. |
| Values from metadata | Complete known argument values, bit flags and comparison operands from indexed workspace rules. For a string literal, the edit preserves the quote style. |
| Completion details | Completion items carry available type, signature and deprecation information. Resolving a supported builtin item can add a manual link. |
| Hover | Inspect a declaration, signature, inferred variable type, PHPDoc, or available builtin documentation. A receiver with several resolved types can expose signatures from multiple branches. |
| Signature help | See the callable signature and active parameter while writing an argument list. A named argument selects the parameter by name. Support includes constructors, methods, attributes and resolved callable values. |
| Incomplete buffers | Supported unfinished argument lists and member expressions can still provide completion and signatures while being edited. |

For example, define `formatReport()` in an indexed project file.

```php
<?php
namespace Demo;

function formatReport(int $width, string $title = 'Report'): string
{
    return str_pad($title, $width);
}

echo formatReport(width: 12);
```

Request completion after the opening parenthesis to see `width` and `title`.
When `width: 12` is already supplied, request completion after a comma to
see `title`. Hover on the function name to see its signature. Signature
help inside the call highlights the parameter bound to `width:`.

## Navigation and symbols

| Request | Destination or result |
|---|---|
| Go to Definition | Opens the resolved symbol. On `new`, it opens a resolved constructor when one is available. On the class name, it opens the class. |
| Go to Declaration | From an overriding method, jumps to available parent method declarations. When there is no parent method, it uses ordinary definition lookup. |
| Go to Type Definition | Opens the class-like declaration of an inferred value, property or call result. Several known types can produce several locations. |
| Go to Implementation | Finds indexed concrete implementations, derived types, overrides and uses of traits where applicable. |
| Find All References | Finds declaration and use sites for the same symbol identity across indexed project files. It honors the client's option to include the declaration. |
| Document Highlight | Marks occurrences of the same symbol in the current document. Local variable lookup follows lexical scope, parameters and supported captures. |
| Document Symbols | Builds the file outline with declarations, and nests class members under their containing type. |
| Workspace Symbols | Searches by name, namespace, substring or initials. A trailing backslash lists a namespace and its descendants. A leading backslash limits a short-name query to global symbols. Use `Report::render` for a member or `Report::$title` for a property. |

Go to Definition on `width:` in the example opens `$width`. For a
resolved call with more than one possible receiver type, the server can
return each matching parameter declaration. Parameter reference searches
include supported named labels and literal unpacked keys. Starting at a
resolved key returns the same binding's references as starting at its
declaration, including keys forwarded through indexed wrappers.

The index resolves traits and visibility adaptations, inherited members,
anonymous constructors and supported literal `class_alias()` registrations.
Navigation to a builtin uses the selected PHP version's declaration stub
when a source location is available. Closed project files support navigation
from current snapshots. The server reads or analyzes source on demand when
the result depends on local values or argument types.

[Workspace indexing](php-analyzer.md#workspace-indexing) describes dependency
files, live buffers and freshness checks.

## Call and type hierarchy

| Feature | Example |
|---|---|
| Prepare Call Hierarchy | Start on a function, method, constructor or resolved invocation to select its callable declaration. |
| Incoming calls | From `render()`, inspect the functions and methods that call it and the ranges of those calls. |
| Outgoing calls | From `buildReport()`, inspect calls it makes, including supported indexed factory and callable dispatch. |
| Prepare Type Hierarchy | Start on a class-like declaration or a reference to it. |
| Supertypes | From `CsvReport`, see its direct base class and interfaces. Expand a result to inspect further levels. |
| Subtypes | From an interface or base class, see direct indexed implementations or children. Expand a result for descendants. |

Hierarchy requests retain declaration identity across follow-up requests,
including when a result file is closed. Call ranges depend on the resolved
call target. Dynamic dispatch with insufficient type information can leave
entries unresolved. Use Find All References for imports and callable
captures, and Go to Implementation for indexed users of a trait.

## Rename and refactoring

Prepare Rename checks whether the selection can be edited and returns its
range and placeholder. Rename returns a workspace edit for the client to
apply. A rejected preparation or rename indicates the editor lacks a safe
edit for the current binding or workspace state.

| Rename target | Edits the server can produce |
|---|---|
| Local variable | Update the binding's declaration, reads, writes and captures when the lexical scope can be verified. |
| Function, class-like name or constant | Update indexed references and imports. Qualified references keep their written qualification style. |
| Method, property or class constant | Update references tied to the indexed declaration. Method and trait edits account for supported inherited calls and aliases. |
| Namespace block | Rename declarations in the selected block and update affected imports and references. Existing declarations in another block stay in place. Global fallback bindings are preserved. |
| Class or namespace with a matching file | Move an eligible single-declaration file through its PSR-4 mapping after text edits. The client must support rename resource operations for a required file move. |
| Named function, method, constructor or attribute parameter | Update the parameter, body and matching PHPDoc, plus confirmed named caller labels or literal keys. Variadic parameters are excluded from this parameter edit. |
| Parameter in an override group | Update the corresponding parameter slot in each editable declaration and its callers, including implementations that use different parameter names. |
| Promoted parameter and property | Update the constructor parameter, promoted property, local uses, resolved property accesses and named constructor arguments together. |
| Local closure or arrow parameter | Update its parameter, captured uses and named calls through a tracked binding whose uses can be proven. |
| Parameter of a factory-returned closure | Update calls that consume the fresh returned closure directly or through proven native forwarding. Both the declaration and a supported caller label can start the edit. |
| Parameter passed through a wrapper | Follow named labels or editable literal argument arrays through supported native and project wrappers. Every relevant consumer of a shared key must agree on its destination. |

### Factory and forwarded arguments

```php
<?php
function makeRenderer(): Closure
{
    return static fn (int $width): string => str_repeat('-', $width);
}

echo makeRenderer()(width: 3);
echo \call_user_func_array(makeRenderer(), ['width' => 4]);
```

Rename `$width` to `columns` from the declaration or either call. The edit
updates the declaration, its use in the closure, the explicit label and the
array key. The same analysis handles resolvable native forwarding chains,
imports and first-class captures of the forwarder. A namespaced function
that shadows a native forwarder changes the binding and can block the edit.
A rename to `callback` is rejected when an affected label would bind
`call_user_func`'s own parameter.

Rename requires current source text for every edited file. Ambiguous
receiver or callable targets, collisions, unknown changes through
references, unresolved unpacking and an escaping factory result can block
the operation. A closure stored in a local variable after a factory call
can still support definition and references while its binding is known.
That form lacks the workspace proof for factory parameter rename.

See the reference for call and client requirements.
[Namespace moves](php-analyzer-reference.md#namespace-rename-and-psr-4-file-moves)
and [parameter rename](php-analyzer-reference.md#workspace-indexing)

## Diagnostics and quick fixes

Parser errors and recognized PHP version violations are reported without
enabling semantic diagnostics. Recovery can report up to five syntax
errors when it can locate independent statement boundaries. A PHP target
change switches version checks and the builtin symbol catalog. Targets
include PHP 5.3–5.6, 7.0–7.4 and 8.0–8.5. For example,
a call to `str_contains()` can resolve on PHP 8.5 and report as undefined
with `diagnostics.undefinedFunction` enabled on PHP 7.4.

| Opt-in diagnostic | What it checks |
|---|---|
| `diagnostics.undefinedClass` | A class-like name that fails namespace and index resolution. |
| `diagnostics.undefinedFunction` | A call whose resolved function name is unavailable in the project or selected builtin catalog. |
| `diagnostics.undefinedMember` | A missing method on a known receiver. |
| `diagnostics.undefinedVariable` | Undefined local reads and use of an unbound `$this`. Guards, captures and proven reference outputs affect the result. |
| `diagnostics.undefinedProperty` | A missing property on a known class, subject to its dynamic property behavior. |
| `diagnostics.undefinedConstant` | An unresolved global constant fetch. |
| `diagnostics.undefinedClassConstant` | An unresolved constant fetch on a known class. |
| `diagnostics.typeErrors` | Incompatible argument types, invalid argument binding and invalid static calls to instance methods. PHP coercion, strict types and documented dependent argument contracts affect the check. |
| `diagnostics.returnTypes` | Incompatible native or supported documented return contracts, and paths that can finish without a required return value. |
| `diagnostics.phpdocTypes` | Type annotations that conflict with native declarations. An annotation that narrows a compatible native type can still refine the value. |
| `diagnostics.deprecatedSymbols` | References to symbols marked with `@deprecated` or `#[Deprecated]`. Completion also marks deprecated items independently of this toggle. |
| `diagnostics.unreachableCode` | Statements after a proven exit, such as `return`, `throw`, a known `never` call or a matching metadata exit point. |

The server pushes diagnostics for open documents when the client lacks pull
support. Clients with pull support can request document and workspace
reports. Workspace reports cover open buffers and indexed project files.
Clients can send previous result IDs to receive unchanged reports. Saves,
watched file changes and unsaved edits to related declarations can refresh
diagnostics.

| Action | Where it is offered |
|---|---|
| Import a symbol | At a supported unresolved class, function or constant diagnostic when the workspace has an import candidate. |
| Replace a legacy spelling | At a PHP version diagnostic with a known canonical replacement, such as a supported legacy cast. |
| Organize imports | In a file with a sortable import group. The edit reorders imports while preserving comments and retaining imports. |
| Generate PHPDoc | On an eligible undocumented class, function or method in an open buffer. The action uses declared and inferred types and follows supported exception paths to add `@throws` annotations. |
| Implement abstract methods | On an eligible class with missing interface or abstract methods. Generated skeletons preserve supported signatures and throw until implemented. Conflicting contracts can suppress the action. |

For example, opt in to argument, return and deprecation checks with these
server initialization options.

```json
{
  "phpVersion": "8.5",
  "diagnostics": {
    "typeErrors": true,
    "returnTypes": true,
    "deprecatedSymbols": true
  }
}
```

[Diagnostics reference](php-analyzer-reference.md#diagnostics) describes the checks in
closed files and which uncertain cases are left unresolved.

## PHPDoc and type inference

Inferred types feed completion, hover, signatures, inlay hints, type
definition and opt-in diagnostics. A native declaration can constrain a
documented type, and a call site can specialize a generic or conditional
annotation.

| Information the server tracks | Examples |
|---|---|
| Values and bindings | Literals, assignments, casts, `new`, static initializers, catch variables, captures, array elements and destructuring. |
| Branches and guards | Type predicates, `instanceof`, `isset`, null coalescing, ternaries, `match`, Boolean short-circuiting and terminating paths. Conflicting reachable paths can produce unions. |
| Receiver and member types | Inherited and promoted properties, property hooks, composed traits, late-static types, chained method returns and nullsafe calls. |
| Native and documented signatures | Function and method parameter types, return types, references, variadics, defaults, named argument binding and supported argument unpacking. |
| Generic templates | `@template` bounds, covariant and contravariant declarations, `class-string<T>` and template substitutions through `@extends`, `@implements` and `@use`. |
| Magic members and mixins | `@method`, property tags and `@mixin` supply member types and may provide a declaration to navigate to. |
| Type aliases | Supported `@phpstan-type` and `@psalm-type` declarations and imported aliases resolve across files. Conflicting aliases at the same precedence remain unresolved. |
| Key and value projections | Array shapes, `key-of<T>`, `value-of<T>`, `T[K]` and indexed constant array keys specialize types when the input is known. |
| Conditional results | A return expression in PHPDoc can select a documented type based on a known literal, type or template at the call. Unknown inputs can retain multiple possible outputs. |
| Output parameters and assertions | `@param-out` refines an argument after a call. Supported `@phpstan-assert*` tags narrow arguments, properties or getter results along matching paths. |
| Callable values | Closures, arrow functions, first-class captures, known function or method strings, callable arrays and objects with `__invoke()`. Known conversions through `Closure::fromCallable()` retain the target signature. |
| Context for callbacks | Callable parameters can infer the type of an untyped closure parameter. The closure's return can supply a template in the result of the call. |
| Factory and constant results | Resolve a returned callable or object from indexed bodies or constants when known. Analysis follows supported aliases, branches, loops, exception handling and forwarded arguments. |
| Constant values and offsets | Indexed literals, enum backing values, arithmetic, concatenation, arrays and known array spreads can feed type and callable resolution. |

The documented callable signature below lets the editor infer the parameter
type in `static fn ($entry) => $entry->name()`.

```php
<?php
final class Entry
{
    public function name(): string
    {
        return 'intro';
    }
}

/**
 * @template T
 * @template U
 * @param list<T> $entries
 * @param callable(T): U $transform
 * @return list<U>
 */
function transformEntries(array $entries, callable $transform): array
{
    return array_map($transform, $entries);
}

function showEntries(): void
{
    $names = transformEntries([new Entry()], static fn ($entry) => $entry->name());
    echo $names[0];
}
```

Hover on `$entry` or enable closure parameter hints to see the inferred
`Entry` type. Hover on the read of `$names` to see `array<string>` after
the callback return binds the result template. Malformed or unsupported
PHPDoc pieces are ignored. Unknown receivers, circular constants and
conflicting sources can leave inference partial.

See [PHPDoc aliases](php-analyzer-reference.md#phpdoc-type-aliases),
[value projections](php-analyzer-reference.md#phpdoc-value-projections) and
[inference limits](php-analyzer-reference.md#limits).

## Workspace metadata

The server reads metadata from `.phpstorm.meta.php` and PHP files in a
directory of that name. Rules are interpreted statically in the
`PHPSTORM_META` namespace. They are never executed.

| Directive | Editor behavior |
|---|---|
| `override()` | Refine a call's return type using an argument type, an element type or a literal-to-type map. |
| `expectedArguments()` | Suggest values and flags for a specified argument position, including named calls. |
| `expectedReturnValues()` | Suggest values when completing the other operand of a direct comparison with the target call. |
| `registerArgumentsSet()` and `argumentsSet()` | Define and reuse named sets of values across indexed metadata files. |
| `exitPoint()` | Treat a resolved call as terminating on a matching path. Optional literal or constant arguments can restrict the rule. |

For a project function `Demo\openReport(string $mode)`, the rule
`expectedArguments(\Demo\openReport(), 0, 'read', 'write');` lets completion
offer `read` and `write` in that argument. Conflicting rules for a return
or a map key leave the regular type inference in effect. See the
[metadata reference](php-analyzer-reference.md#workspace-metadata) for supported operands
and templates.

## Formatting

| Feature | What changes |
|---|---|
| Format document | Normalizes PHP indentation and spacing using the grammar, including nullable type markers, ternaries, named labels, closures and alternate control-syntax blocks. |
| Format selection | Returns changes inside the selected range. The surrounding code can still supply indentation and parse context. |
| Layout formatting | With `formattingLayout: true`, can move braces, separate declarations and adjacent statements, and lay out already split parameters, arguments, interface lists and control headers. |
| Embedded formatting | With `formattingEmbedded: true`, normalizes supported HTML tag spacing, CSS and JavaScript in PHP templates. |

For example, format `if($enabled){ echo formatReport(width:12); }` to normalize
spacing. Enable layout formatting when you also want the body on separate
lines. The default PHP pass preserves source line numbers. Layout can change
diagnostic or backtrace line numbers, so PHP templates with closing tags
and buffers with `__LINE__` use the line-preserving PHP pass.
`__halt_compiler()` suppresses formatting.

[Formatting details](php-analyzer-reference.md#formatting) cover comments, multiline lists,
range constraints and the difference between PHP and embedded whitespace.

## PHP templates, HTML, CSS and JavaScript

| Feature | What to try |
|---|---|
| HTML tag completion | Complete start tags and closing tags in markup. |
| HTML attributes and values | Complete tag-specific or global attributes and supported enumerated values. Existing attribute names are excluded. |
| CSS property and value completion | Complete common CSS properties and keywords inside `<style>` or a `style` attribute. |
| CSS selector completion | Complete an ID or class selector against matching HTML names in the same template. |
| JavaScript completion | Complete supported keywords, browser globals and members in recognized script blocks. |
| DOM selector completion | Complete a string in supported calls such as `document.querySelector()` or `document.getElementById()`. |
| Selector definition | Jump from a supported CSS or DOM selector to the ID or class in the HTML markup. |
| Static PHP pieces in selectors | Resolve names built from literal text and supported short echoes with known output. Completion edits the selected written segment while preserving the echo expression. |
| Asset links | Open existing local files named in static HTML `href` and `src` attributes. Relative paths use the template directory. Root-relative paths use `documentRoot` or the workspace root. |
| PHP source links | Open existing local files from static `include` or `require` expressions and supported local PHPDoc `@see` paths. |

```php
<section id="summary" class="report-<?= 'ready' ?>">Report</section>
<style>
    .report-ready { display: grid; }
</style>
<script>
    const summary = document.querySelector('#summary');
</script>
```

Request definition on `.report-ready` in the style block or on `#summary`
in the script. Known short echoes contribute to the rendered selector
without executing the template. Unknown dynamic output can leave the
target unresolved.

Embedded formatting can change rendered whitespace. It protects unsupported
dynamic regions and template markers. Some static echoes can be projected
safely so surrounding text can be formatted, including a supported
`json_encode()` expression in a complete JavaScript value position. See
[HTML completion](php-analyzer-reference.md#html-completion),
[document links](php-analyzer-reference.md#document-links) and
[embedded formatting rules](php-analyzer-reference.md#formatting).

## Editor views and debugger integration

| Feature | Behavior |
|---|---|
| Fold code | Folds multiline declarations, matched blocks and delimiters, comment runs, import groups, regions and heredocs. |
| Expand selection | Grows the selection from the token to enclosing delimiters or declarations and then the document. |
| Semantic tokens | Supplies whole-document and range tokens for types, functions, methods, parameters, properties, enums and other PHP syntax. The legend includes modifiers such as static, readonly, deprecated and builtin. |
| Parameter-name hints | Shows labels for eligible positional arguments when `inlayHints.parameterNames` is enabled. |
| Closure parameter type hints | Shows inferred types on eligible untyped callback parameters when `inlayHints.closureParameterTypes` is enabled. |
| Return type hints | Shows supported declared or inferred call result types when `inlayHints.returnTypes` is enabled. |
| Reference Code Lens | Shows the number of indexed references at a declaration and opens the returned locations through the client command adapter. |
| Implementation Code Lens | Shows implementations on interfaces and supported abstract declarations. |
| Override and parent Code Lens | Links a method to related overrides or its parent declaration. |
| Trait-user Code Lens | Lists declarations that use the trait. |
| Inline debugger lookups | Sends case-sensitive variable names visible in the stopped source frame and requested range. The debugger supplies the runtime values. |

Parameter-name and closure-parameter hints are on by default. Return hints
are off by default. To enable Code Lens, set a client command for
`codeLensCommand` or enable `phpAnalyzer.codeLens` in the bundled extension.
The client also needs to support displaying the resulting locations.

## Workspace and client lifecycle

| Feature | What to expect |
|---|---|
| LSP session | `initialize` negotiates editor capabilities, `initialized` starts indexing, and clients close the session with `shutdown` then `exit`. Positions use UTF-16. |
| Document synchronization | Incremental open, change, save and close notifications keep the buffer state current. An open buffer supplies symbols even when the file on disk changes. |
| Untitled buffers | Analyze supported `untitled:` PHP buffers before they have a filename. |
| Multiple roots | Add and remove workspace folders through client notifications. Cross-file features use the current set of roots. |
| Background indexing | Index accepted workspace files in the background. Progress reports are available during discovery and indexing. Long supported requests can be cancelled. |
| Dependency discovery | Parse package-manager class maps, namespace mappings and file lists as source data. With `indexVendor` enabled, dependency declarations can supply navigation and types. |
| File updates | Use watched-file notifications when the client can register them. Otherwise poll closed indexed files for changes. Deleted or stale results are withheld while changed files are refreshed. |
| Persistent index | Set an absolute `storagePath` at initialization to reuse prepared index data across sessions. Changed files and incompatible snapshots are reanalyzed. |
| Index scope and limits | Set file extensions, exclusions, maximum file size and file count. The server reports a truncated scan. Open buffers can still be analyzed when they are outside the disk indexing limits. |
| Live settings | Change settings through `workspace/didChangeConfiguration`. Index-affecting settings rescan the roots, and changing the PHP target or short-tag setting can reanalyze buffers. |
| Workspace path aliases | A configured root and a resolved path can refer to the same file. Where the server can reconcile them, results use the URI of the open buffer. |
| Extension commands | The bundled client registers server restart, output, index cache clearing and location display commands. Its status item reports server availability and indexing progress. |

The workspace index covers configured roots and accepted extensions.
It does not execute application code or dependency setup scripts. A partial
index can return partial navigation results. Refactorings that need the
complete set of call sites or declarations require indexing to finish.

See [settings and defaults](php-analyzer-reference.md#configuration),
[workspace freshness](php-analyzer-reference.md#workspace-indexing) and
[editor setup](php-analyzer.md#editor-setup).

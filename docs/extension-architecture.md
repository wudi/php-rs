# Extension architecture

The objective is a complete php-rs extension module system, preserving the
pinned PHP 8.5.14-dev behavior of the default build. Runtime integration follows
CPython's separation of definitions and instance state, Lua's explicit context
and registration tables, and Node-API's separation of an external native ABI
from engine internals.

## Current implementation

`builtins/extensions.rs` contains immutable extension definitions and prepares
an `ExtensionRegistry` before a VM is mutated. Definitions supply native function
tables, VM-local installation callbacks, versions, dependencies and request hooks.
The registry rejects ambiguous names, missing required dependencies, conflicts,
cycles and conflicting native function handlers. Missing optional dependencies
are allowed. Module lookup is case-insensitive and length-aware.

An implementation table can contain functions from several PHP extensions.
Each native function registration identifies its owning extension explicitly.
Native handler lookup remains a direct function pointer.

The following orders are deliberately distinct:

- Module enumeration preserves the reference's module registry order.
- Dependency activation puts present dependencies before dependents.
- VM-local installation preserves the existing constants, stdio and native-hook
  setup sequence. These callbacks install engine data; they are not process MINIT.
- Request shutdown reverses the dependency-sorted module registry, as PHP's
  handler collection does. This runs pcntl cleanup before session shutdown;
  module registration numbers are reflection metadata rather than hook order.
- Function reflection uses generated reference registration order; class
  reflection retains its PHP-specific registration-order corrections.

Module numbers and dependency names, spelling and order come from the reference
through `scripts/gen_extension_metadata.php`. The same metadata supplies canonical
function names and registration order for function enumeration and reflection. The checked-in generated file must
reproduce byte-identically. Request hook bookkeeping belongs to each VM; shared
definitions contain no PHP values. Bundled typed extension state remains in
`Vm.ext`; custom module state uses the request-state API described below.

The registry has a post-shutdown phase after resource closure. Libxml releases
its entity-loader callback at request shutdown and clears error/context state
in post-shutdown, matching php-src's post-deactivate phase. Its parser bootstrap
is owned by libxml rather than DOM, so selecting SimpleXML alone works. Native
I/O and error bookkeeping is thread-local and installed once per worker thread;
nested parses retain their own previous error scope. The external entity loader
and node-free dispatch hooks are process-wide and installed once; the node-free
callback accesses Rust's thread-local node cache.

Hosts select modules with `ExtensionRegistry::select_builtins`, then pass an
`Arc<ExtensionRegistry>` to `Vm::with_extensions`. Core is mandatory. Required
dependencies are included automatically; optional dependencies are included only
when selected or required by another selected module. Module order stays in the
reference order. A registry can be shared across requests and threads; each VM
owns its request state and never changes its registry after construction.

Selected registries gate lazy builtin classes, compiler availability queries,
class/interface enumeration, constants, INI access and module introspection.
Module info, PDO driver enumeration/construction, native stream wrappers,
compression/iconv filter factories and OpenSSL transports also honor selection.
User wrappers can occupy a disabled native wrapper name without invoking that
native implementation. Native payload collection uses `gc_trace`; release order
uses `trace`, and request teardown still dismantles intentionally opaque cycles.
Reference class and INI ownership is generated alongside dependency metadata.
Native handlers in mixed Rust files are normalized before selection, so ctype
can be enabled independently of standard. Builtin implementation tables cannot
be replaced through the public builder; custom modules have their own tables.

`ExtensionDefinition::new` creates a custom module. `with_tables` attaches native
functions and `with_version` supplies its version. `get_extension_funcs` and
reflection report each custom function under its registered module. The public
`php_engine::extension` module reexports the Rust authoring API. To run the
embedded-host example, use:

```sh
cargo run -p php-engine --example extension
```

## Bundled declarations

Use `php_function!` with `php_param!` in the same table as the native handler.
Use `php_method!` in the owning class declaration. These macros construct PHP
signature metadata as Rust data, including parameter names, types and defaults.

```rust
php_function!("standard", sort(
    php_param!(&array: array),
    php_param!(flags: int = php_constant_default!(SORT_REGULAR))
) -> true)
```

Use `prefer &` for a parameter that prefers a reference, `...` for variadic
parameters, and a string literal for a PHP parameter name that is a Rust keyword.
An internal class declares methods, inheritance, properties and constants in
`builtins/class_declarations.rs`. The VM materializes its own function and class
objects on demand.

For example, `JsonSerializable` declares its method with the public, abstract
and tentative return type flags.

```rust
php_method!(b"jsonSerialize", () -> mixed;
    flags: acc::PUBLIC | acc::ABSTRACT | acc::TENTATIVE_RETURN_TYPE)
```

The `functions/native_rust_signatures.php` differential case checks calls,
named arguments, by-reference parameters and Reflection metadata.

## Native function, constant and INI declarations

For an embedded host or native extension, `with_functions` takes
`FunctionDefinition` records with the registered name, native handler and PHP
declaration source without an opening tag. Namespace/import
statements and one empty function are permitted. Registry preparation parses and
compiles the signature, rejects executable code and mismatched/duplicate names,
and stores no compiled PHP values. Each VM lazily materializes its own metadata.
Parameter names, defaults, types, reference flags and return metadata therefore
use the existing PHP compiler and reflection machinery. Named functions preserve
their declared spelling while lookup remains case-insensitive. Custom handlers
never inherit a same-named builtin's opcode or native argument-parsing shortcuts.
`with_tables` remains the untyped registration path.

Rust handlers receive `&mut Vm` and `&mut args::Arguments`. `get` returns an
owned read view: retain that view when borrowing a value across PHP callbacks.
It shares the argument's storage without incrementing the PHP value's refcount.
Use `to_value` to copy a PHP value or `deref` to read through references. Writes
through a PHP reference use its `ZRef`; `replace` and `take` instead replace or
consume the argument slot itself. Frame/handler views observe the same slot
updates, while cloning arguments makes an owning snapshot. This replaces the
old mutable-slice Rust handler API; embedded Rust modules must be recompiled.
The external C ABI and its opaque handles are unchanged.

`with_constants` takes immutable `ConstantDefinition`/`ConstantValue` records.
Values include binary strings and nested arrays with integer/string keys. Registry
validation rejects conflicting names, cyclic arrays and append overflow; each VM
instantiates fresh PHP values. Constant ownership and declaration order are shared
by reflection and categorized constant enumeration. A selected custom extension
can use a name from an unavailable builtin without activating that builtin.

`with_ini` takes `IniDefinition` records with nullable binary defaults, `IniAccess`
permissions and an optional `IniModify` callback. Defaults are initialized during
VM construction; rejection returns `RegistryError::Initialization` after cleaning
up partial request state. Callbacks receive Startup, Runtime, Restore or Shutdown
and run without borrowed configuration tables. Runtime updates enforce user
permissions and reject recursive modification of the same directive. Handlers
must validate before committing their own native side effects.

Accepted startup values are kept separately from the raw configuration hash.
`ini_get_all` reports this master value, runtime writes change only the local
value, and `ini_restore` replays the accepted master. A rejected runtime restore
keeps the current value; request shutdown forces restoration even when a callback
rejects it. Reflection, module info and
`phpinfo` expose the custom module's directives and permissions.

`with_classes` takes `ClassDefinition` records: a registered name, declaration
source, a static `NativeClassHandlers` table and optional native clone callback.
The declaration supports classes, interfaces, traits and enums, including PHP
properties, constants, attributes and inheritance. Concrete methods have empty
bodies and exactly one native handler; abstract methods have no handler. Native
property hooks are currently rejected. Names used by bundled engine classes are
reserved, even when their module is disabled, because several engine handlers
still recognize these identities by name.

Classes are materialized lazily through the normal linker. Class IDs, method
scope, inheritance checks and PHP metadata remain VM-local. Enumeration preserves
registry order before a class is first used, while reflection reports the owning
custom module. An allocation callback returns native object payloads implementing
`NativeData`; user subclasses inherit this allocator, as do native subclasses
without their own allocation callback. Payload destructors run outside the payload
borrow and can call PHP. Native cloning requires an explicit callback (inherited
from a custom parent when its allocator is inherited); otherwise cloning an object
with native data raises an error. Ordinary property-only classes clone normally.

## Persistent module state

`with_process_init` installs one `ProcessInit` callback per registry instance.
Validation completes before any initializer runs. Initializers run in dependency
order with a `ProcessContext`, which exposes module metadata and already
initialized persistent state. They receive no VM. Returning an error aborts
registry construction and releases previously initialized modules in reverse
order. Declare dependencies to guarantee their state is ready first.

Return `ProcessData::new(|| native_data)` with `Send + Sync` native data. PHP
values do not satisfy these bounds. `registry.process_state::<T>(name)` returns
a checked `ProcessState<T>` handle; names are case-insensitive and a wrong type
returns an error. The registry can be reused across requests and worker threads;
separately constructed registries have separate persistent data.

`ProcessState::with` accesses native data outside PHP request memory accounting.
Use native synchronization for mutation. Leave the closure and release locks
before invoking PHP, since its allocations must remain subject to request limits.
Build PHP return values outside this closure. Initialization and native Drop also
run outside request accounting, including final release on a different thread.
Native destructors must not access PHP or thread-local request stores.

The registry releases its persistent state in reverse dependency order when its
last owner is dropped. Escaped typed state handles extend native resource lifetime
until their own last owner is dropped; store dependency handles in native data
when that resource needs them to remain alive. The default static builtin registry
lives for the host process. These are persistent native resources, separate from
each VM's request-start and shutdown hooks.

## Request state and startup

`Vm::extension_state(name)` returns the loaded module's `Rc<RequestState>`.
Names are case-insensitive. `initialize<T>` stores native request data once;
`data<T>` clones an `Rc<T>` without keeping a state borrow across PHP callbacks.
Native data stores PHP references through `retain`, `get`, `replace` and
`release`, rather than holding `Zval` fields itself. Retained values are strong
external GC roots. Their handles are checked against both their owning state and
a monotonically allocated identity; released, cross-module and cross-request
handles cannot become valid again. Strings retain their full byte length,
including embedded NULs.

A retained handle is copyable, with all copies referring to one root. Releasing
any copy invalidates the others. `get` returns an owned value, so a callback can
release its own retained handle while it executes. Object payloads must not trace
these request roots again: only directly owned PHP values are payload edges.

`Vm::start_request` establishes the global scope, activates output and the timer,
and runs request hooks before compilation. Set request metadata and startup INI
values before calling it. Script execution, lint and shell startup call it
automatically; repeated calls in one request preserve globals and run hooks once.
A syntax error still receives full request cleanup. Startup failure prevents
compilation, including diagnostics that would otherwise come from the script.
Compiler bookkeeping is excluded from the heap model while retaining live and
peak usage from data allocated by startup hooks.

Custom modules can use `with_fallible_request_start` to return a startup error.
Startup records each attempted module before calling it. A failure stops later
startup callbacks, output-handler initialization, prepend/preload files and the
main script. Cleanup includes the failing module's partial state, then its
started dependencies in reverse order. Unattempted custom modules receive no
shutdown hooks. Bundled cleanup still runs for installed builtin state. An
original PHP exception is preserved, and a failed startup is never retried.

Full VM shutdown is idempotent, including reentry from cleanup callbacks. After
post-shutdown hooks, request states close in reverse dependency order: mark the
state closed, extract roots and native data, release both borrows, then drop the
roots before native data. All value/data operations on an escaped state handle
subsequently return `StateError::Closed`. A cloned native `Rc<T>` may outlive the
request; it must contain native data and retained-handle identifiers, not PHP
values. Object payloads can retain that `Rc<T>` until their own finalization.

Dropping an unrun VM or discarding a VM during Rust unwinding also closes its
states without executing PHP callbacks. A Rust panic requires discarding the VM;
this does not promise recovery of partially unwound interpreter frames. Keep
`RequestGuard` alive until after dropping the VM: it dismantles remaining object
cycles even with PHP GC disabled. The external native ABI catches host API panics and marks the VM for disposal.

## Native payload lifetime

Rust object payloads implement `object::NativeData` and can be attached through
`ZObj::attach_native`. Attachment rejects occupied, borrowed and finalized
objects, and registers a native destructor with the VM when provided. `trace`
reports every strong PHP reference the payload owns exactly once. `gc_trace`
normally delegates to `trace`; builtin compatibility exceptions can expose the narrower set that
PHP's handler exposes. The collector uses that policy while discovering cycles,
and full tracing while ranking release order. Request teardown dismantles all
payloads even when PHP GC is disabled.

Payload `Drop` releases native resources without executing PHP. A payload that
needs PHP-visible destruction supplies `NativeData::destructor`; the engine
releases its payload borrow before invoking that hook. Extension callbacks must
also release payload/array/reference borrows before calling PHP or collecting
cycles. Shared native storage needs one owner for each traced PHP edge.

Run the host integration checks with:

```sh
cargo test -p php-engine --test extensions --test extension_state --test extension_lifecycle --test extension_declarations --test extension_classes --test extension_process
```

They cover selected declarations and providers, shared registries across worker
threads, XML callback reentry, cached compilation across registries, user wrapper
and filter overrides, custom function ownership, retained-root callback reentry,
failed startup, native cycles, worker reuse and request finalization. The Rust
example initializes a per-request call counter and executes two isolated requests
against the same registry, including a typed function, constant and configurable
INI prefix, plus a lazily declared native class. The C ABI and loader are described below.

## External C ABI and loading

[`include/php-rs/extension.h`](../include/php-rs/extension.h) defines ABI version 1.
It contains C layouts and opaque integer context/value/reference handles; no Rust
layout crosses the boundary. [`examples/native`](../examples/native/README.md)
contains build instructions, a working C module and the callback/lifetime contract.
An embedded host can use `extension::native::load` with `Vm::with_extensions`.
The `native_extension` Rust example keeps its VM in a Box while executing native
callbacks, including callbacks that can suspend.

The loader checks the descriptor prefix before reading its body, validates its
version, size, thread-safety flag and tables, copies declaration metadata, and
caches success/failure by canonical path. Libraries stay resident for the host
process. Registry preparation validates dependencies and collisions before any
process initializer runs. These libraries use the php-rs ABI; PHP engine extension
binaries have a different ABI.

Contexts validate thread, executing native frame and API reentry ownership.
Frame argument storage identifies a native call while it moves between suspended
fibre stacks, so fibres may resume out of nesting order. Call-scoped values and
borrowed binary bytes remain rooted until callback return. Nullable INI callbacks
receive an explicit unset value, and request initialization can read accepted
settings without calling PHP. Retained references
use request-state roots; native resource value slots expose object edges to GC.
Reference assignment uses the engine's typed-property checks. Exceptions propagate
through callbacks, and host API panics cannot unwind across C frames.

CLI startup reads repeated extension directives before constructing execution
VMs. CLI/module info, reusable workers, HTTP server and FPM share the prepared
registry. The startup guard releases its persistent ownership after workers stop.
Native INI declarations exist before configuration values are applied.

VM disposal returns through suspended native callbacks with bailout set, without
running PHP finally/destructor/shutdown callbacks. Each callback must return
promptly after bailout. The coroutine's Rust/C stack then returns normally;
registered native finalizers run without forced Rust unwinding through C frames.
Request identities prevent one VM's teardown from closing another VM's fibres.
The ABI test suite covers abandonment and host unwind, callback reentry, retained
root release, traced cycles, binary strings, signatures/reflection, factory
allocation, native cloning, startup rollback and concurrent/reusable workers.

## Adding an in-tree optional extension

Opt-in modules live under `crates/php-engine/src/builtins/<name>/` and export
one `ExtensionDefinition`. Adding a module takes three edits:

1. Add an `ext-<name>` feature to `crates/php-engine/Cargo.toml`.
2. Forward it from `crates/php-cli/Cargo.toml`.
3. Add one line to the `optional_extensions!` manifest in `builtins/mod.rs`.
   The manifest declares the Rust module and appends its definitions to the
   registry in the listed order.

Put regression cases for the module in `crates/php-cli/tests/compat/<name>.rs`
and gate that module on its Cargo feature. The engine compat suite loads only
the bundled php-src modules, so a new opt-in module needs no exclusion there.

Keep everything else inside the module. `with_info` supplies the `phpinfo()`
and `--ri` rows. `builtins/ext_kit.rs` provides the `ext_functions!`,
`ext_int_constants!` and `ext_class!` declaration macros together with helpers
for arguments, diagnostics, INI values, request state and object payloads.
`with_object_handlers` attaches comparison, cast, debug-info, dimension and
native foreach callbacks to a class, and `with_custom_argument_check` lets a
function handler validate its declared parameters itself.
`with_method_arguments` declares method parsing adjustments such as a wider
arity or a replacement argument type. The VM resolves these rules once per
function and caches the result. `ObjectHandlers::direct_methods` lists hot
methods that may run without a call frame when their arguments need no
coercion and the call cannot fail or run PHP code.

`with_deprecated_constants` attaches `ConstantDeprecation` entries to a
module's constants, and `ConstantValue::ComputedBytes` resolves a string
constant, such as a linked library version, when the module is installed.
Both are stored in the shared startup template.

`ObjectHandlers` dimension fields (`dim_read`, `dim_read_w`, `dim_write`,
`dim_isset`, `dim_unset`) override `$obj[$key]` access. A missing callback
falls through to the ordinary object path. `foreach` is a `NativeForeach`
cursor: `start` prepares the object that `fetch` walks, and `by_ref` supplies
the error used when foreach is by reference. Default builds pay only the
`object_handlers` field check. `read_property` can answer `$obj->name` reads
and returns `None` to fall through. `write_property`, `unset_property` and
`isset_property` cover the other property operations, and
`object_properties` supplies the property table used for casts and
enumeration. `cast_number` converts an object to a number and may raise
diagnostics through the VM. Subclasses inherit the handlers of their parent.

A class declaration that contains `@strict-properties` rejects dynamic
properties. `@not-serializable` marks a class that cannot be serialized.

Registries made only of in-tree modules reuse the per-thread startup template
for functions and scalar constants. INI defaults are applied to each request.
A module that installs per-request state at construction through
`with_install` opts out of that template, so prefer request hooks.

## Optional builds and provider selection

The default feature set retains the pinned reference modules. The CLI forwards
extension features to its engine dependency. The following table lists selected
optional providers and their backends.

| Cargo features | Backend |
| --- | --- |
| `ext-openssl` | OpenSSL PHP functions, certificates and stream transports |
| `ftp-tls` | independent OpenSSL backend for FTP-SSL |
| `ext-zlib` | Rust deflate encoder and zlib-rs decoder |
| `ext-bz2` | Rust codec shared with Phar and Composer |
| `ext-curl` | libcurl (engine); Composer also needs libcurl independently |
| `ext-intl` | ICU and the ICU C++ shim |
| `ext-zip` | Rust ZIP reader, writer and compression codecs |
| `ext-libxml`, `ext-dom`, `ext-simplexml`, `ext-xml`, `ext-xmlreader`, `ext-xmlwriter`, `ext-soap` | shared libxml2 and XML shims |
| `ext-xsl` | libxslt/libexslt plus the shared XML backend |
| `ext-mbstring` | Ferroni for multibyte regular expressions in Rust |
| `ext-gd` | libgd |
| `ext-sodium` | libsodium |
| `ext-gettext` | Rust MO catalog reader and plural rules, using shared character codecs |
| `ext-ldap` | OpenLDAP with SASL support, Rust BER codecs for matched values, pre/post-read and VLV controls |
| `ext-readline` | Rust line editor using the OS terminal interface |
| `ext-pdo-dblib` | FreeTDS DB-lib |
| `ext-pgsql`, `ext-pdo-pgsql` | shared libpq |
| `ext-sqlite3`, `ext-pdo-sqlite` | shared optional libsqlite3-sys/system SQLite |
| `ext-mysqli`, `ext-pdo-mysql` | shared MySQL client shim/library |
| `ext-imagick` | ImageMagick MagickWand |
| `ext-enchant` | Enchant 2 |
| `ext-zstd`, `ext-lz4`, `ext-lzf`, `ext-brotli`, `ext-snappy` | `zstd` with its Rust backend, `rs-lz4`, `brotli` and Rust implementations of LZF and Snappy |
| `ext-amqp`, `ext-decimal`, `ext-maxminddb` | none: pure-Rust implementations |
| `ext-sqlsrv`, `ext-pdo-sqlsrv` | none: pure-Rust TDS client (`tiberius`) on the shared tokio runtime; opt-in, not in `default`, see [SQL Server](sqlsrv.md) |

The gettext extension stores domain bindings and parsed catalogs in the request.
It checks the active locale and the language search list on each lookup.
On macOS it uses the locale environment variables and recognizes existing
Homebrew catalog directories. Linux uses the current locale category.

The readline extension keeps its callbacks, line buffer and history in the
request. It retains PHP's `READLINE_LIB` and `library_version` compatibility
strings and reads and writes EditLine V2 history. The interactive shell uses
`PHP_HISTFILE` or `$HOME/.php_history`. With no filename, the history functions
use `.history` in the account's home directory. Use explicit temporary filenames
in tests. Overriding `HOME` alone does not isolate those functions.

The TLS backend is selected by `native-openssl`. The public OpenSSL extension,
FTP-SSL and MySQL interfaces select it independently; compiling a backend consumer
does not register the public OpenSSL module. Plain TCP works without the backend.
`ftp_ssl_connect` is registered only with `ftp-tls`, matching PHP's independent
FTP-SSL build option. Local handshake tests cover TLS certificate capture and
FTP-SSL login with the public OpenSSL module absent. Composer/libcurl keep their
own TLS dependencies independently of the engine provider.

The database interfaces are independent. A shared library remains linked while
one interface needs it. Shared implementation files do not register the other
interface's PHP functions or classes. PDO's legacy driver constants and dynamic
methods follow the selected driver, and mysqlnd's info table lists only enabled
interfaces. Module numbers and default enumeration order remain unchanged.

Composer reads and writes tar.bz2 archives with the Rust bzip2 codec even
when the PHP bz2 extension is disabled. The PHP extension reports the Rust
codec version in `phpinfo()`. On Ubuntu 26.04 the full build still loads
libbz2 indirectly through FreeType (via GD).

Composer creates ZIP archives with the engine's Rust `zip-writer` feature.
It installs ZIP distributions with the Rust `zip` crate. Both paths work
without `ext-zip` or external ZIP tools. The PHP ZipArchive API, `zip_*` functions
and `zip://` streams share a Rust archive implementation. Phar has its own
parser and signature layout.

XML providers retain the reference dependency graph. XMLReader and XSL require
DOM; the other XML providers require libxml. Their implementation modules share
document ownership and native types, so they compile together under `ext-libxml`
while PHP declarations and function tables register only for their own features.
The XPath callback bridge belongs to this shared layer and works without XSL;
libxslt and libexslt are linked only for `ext-xsl`. EXIF's text decoder remains
available when the native XML backend is absent. SOAP's existing declaration
surface follows its own flag; this does not add a SOAP implementation.

The multibyte encoding helpers remain shared with iconv and EXIF when the
mbstring provider is disabled. Its PHP functions, INI settings and the Rust
regex engine follow `ext-mbstring`.

Compression providers gate their stream payloads, filter state, classes, INI
handlers and output buffers as well as their codecs. Phar retains
its provider checks before decoding or changing compression flags. Its codec
dispatcher reports unavailable or failed decoders; archive reads propagate that
failure instead of treating compressed bytes as the decoded image. Without zlib,
compressed SWF image probing emits PHP's static-zlib notice and returns false;
uncompressed SWF remains available. Composer's archive support uses Rust
codecs independently of the engine's zlib provider. The CLI's curl dependency
still brings in native zlib on some platforms.

For example:

```sh
cargo build -p php-cli --no-default-features
cargo build -p php-cli --no-default-features --features ext-pdo-sqlite
```

The all-disabled build and each individual database interface run the registry
integration tests. SQLite tests execute in-memory queries in both interfaces;
CLI native-loader tests also run with these optional features disabled. On macOS,
`otool -L` verifies that disabled native libraries are absent. `SYBDB_LIB_DIR`,
`PQ_LIB_DIR` and `SQLITE3_LIB_DIR` allow alternate native library locations.

Foundation backends such as PCRE, timelib, password hashing and shared text/URI
helpers remain required by the bundled engine. This feature set controls optional
native provider families; registry selection controls the PHP module surface.
Rust declarations identify the owning module. Shared implementation tables
discard functions owned by absent providers, and Cargo features gate the
corresponding class declarations.

Phar compression and signature inventories follow the selected request registry.
Archive open rejects unavailable whole-file and entry compression before decoding;
compression methods reject unavailable providers before changing archive state.
The registry is immutable for a request, so accepted archives retain the same
provider availability until request cleanup. OpenSSL signing remains a preexisting
Phar implementation limitation.

Native loading is a startup operation. PHP `dl()` retains its existing unsupported
behavior; request-time registry mutation is outside this SDK's lifetime contract.
Composer platform inventory and script callback VMs use the CLI's prepared native
registry, including extensions loaded by startup INI files and `-d extension=...`.

## Design references

- [CPython module objects](https://docs.python.org/3/c-api/module.html): separate
  shared definitions from instance state; traverse, clear and free have distinct
  responsibilities. php-rs must preserve PHP request lifetime and shutdown order.
- [Lua C API](https://www.lua.org/manual/5.4/manual.html#4.1) and
  [registration tables](https://www.lua.org/manual/5.4/manual.html#luaL_Reg):
  explicit interpreter context and function registration tables keep host
  integration small and direct.
- [Node-API](https://nodejs.org/api/n-api.html): engine-independent native ABI,
  call-scoped handles, explicit longer-lived references and environment cleanup.
  These guide the external ABI; the Rust registry exposes
  engine types and makes no binary compatibility promise.

## Completion requirements

The extension SDK implements the following contracts:

- [x] Route native class behavior, constants and INI ownership through the registry,
  retaining lazy declarations and PHP-visible ordering.
- [x] Provide a supported registry selection/construction path for embedded hosts;
  gate declarations on the enabled module set.
- [x] Finish lifecycle contracts for failed startup, request shutdown, post-shutdown,
  process/persistent state and cleanup across reusable worker requests.
- [x] Provide request-scoped native state that exposes held PHP references to GC,
  supports clearing cycles and deterministic native resource destruction.
- [x] Gate optional extensions and their native build dependencies together. The
  default feature set must retain the pinned reference surface.
- [x] Provide a versioned C ABI with opaque contexts and values, call-scoped handles,
  explicit retained references, native resource finalizers, binary-safe strings,
  PHP exception/by-reference/callback rules and no Rust layout or unwinding
  across the boundary. Stable ABI support is separate from request isolation.
- [x] Implement loading and compatibility validation for that php-rs ABI. Libraries
  stay loaded for the host lifetime while objects or callbacks can reference
  their code. PHP engine extensions use a different ABI.
- [x] Supply working Rust and C extension examples, authoring/build instructions,
  and tests for invalid ABI versions, dependency failures, isolation, GC roots,
  callback reentry, cleanup and repeated requests.
- [x] Complete repository gates: formatting, warning-free release build, Rust tests,
  differential cases, original relevant PHPTs, reference probes and a final
  rebase on master. Compare failures against the same baseline harness.

Final verification: 738 Rust tests passed (2 ignored), all 1,050 differential
cases matched the pinned reference, and 89 cached cross-request responses were
byte-identical. All 66 module function lists matched the reference. The relevant
OpenSSL, FTP, stream and extension-introspection PHPT corpus introduced no new
failure paths compared with the saved baseline. Optional-build tests cover the
all-disabled engine/CLI and independent backend consumers; release builds and
formatting checks are warning-free.

Function and INI enumeration now uses the same generated module metadata for
default and selected builds. Function lists preserve reference spelling and order
while excluding compiled-out handlers. The metadata generator must reproduce
byte-identically; differential cases cover iconv INI ownership, DOM names and
intl registration order.

CLI lint emits its result through PHP output before request shutdown, and each
lint operand has its own request. Plain CLI commands also keep a `RequestGuard`
until after VM disposal and before persistent module ownership is released;
this dismantles native cycles and runs finalizers even with PHP GC disabled.
GC reset drains deferred values outside the queue borrow and suppresses new
roots while releasing them; unbuffered reference cycles are dismantled too.
Module information paths run request hooks, including a missing `--ri` lookup;
version output only initializes and releases persistent module state.

The lifecycle audit now includes host abandonment with suspended C callbacks.
`Vm::drop` marks the VM as abandoning, resumes only its suspended fibres with
bailout set, suppresses PHP destructor dispatch and invalidates ABI environments
before closing request state. The integration checks cover fatal termination and uncaught exceptions, including
their different PHP finally rules. The broader reflection/type/callback/fibre/GC/
output/Phar PHPT corpus has the same failure set as the saved pre-ABI baseline.

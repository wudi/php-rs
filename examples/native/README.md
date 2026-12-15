# Native php-rs extensions

`greeting.c` is a complete C extension using the versioned API in
[`extension.h`](../../include/php-rs/extension.h). It registers a typed function,
request-local data and thread-safe persistent data. PHP signatures use the same
parser and argument checking as Rust extensions.

Build on macOS from the repository root:

```sh
cc -std=c11 -fPIC -dynamiclib -Iinclude examples/native/greeting.c -o greeting.so
cargo build --release
target/release/php-rs -n -d "extension=$PWD/greeting.so" -r 'echo NativeGreeting\greet("PHP"), "\n";'
target/release/php-rs -n -d "extension=$PWD/greeting.so" --ri native_greeting
```

On Linux, replace `-dynamiclib` with `-shared`. The expected script output is
`Hello, PHP`. Startup loading accepts absolute paths, relative paths containing a
directory, or names resolved against `extension_dir` (with `.so` fallback).
`extension=` can appear repeatedly in php.ini, scanned INI files or `-d` options.
`-n` suppresses configuration files. CLI, reusable workers, the HTTP server and
FPM share the prepared registry; request-level FPM pool directives cannot load
new libraries.

An embedded Rust host can run the same module through:

```sh
cargo run -p php-engine --example native_extension -- ./greeting.so
```

This executes two requests against one registry. Each request has fresh native
request data; the atomic persistent counter is shared. Keep a VM at a stable
address while callbacks can suspend, as in the example's `Box<Vm>`.

## Contract

Export `phprs_module_v1`. Return an immutable, library-lived descriptor with the
ABI version, structure size, `PHPRS_THREAD_SAFE`, module identity, declarations
and callbacks. The entry point only supplies metadata. Acquire native resources
in initialization callbacks. All descriptor pointers, spans and callbacks must
be valid; libraries are trusted native code. To port a PHP engine extension to the **php-rs ABI**, adapt its
source to this header and rebuild it.

The host validates versions, sizes, flags, table bounds, dependencies, declarations
and registration collisions before initialization. Libraries remain resident for
the host process, including rejected libraries whose entry point ran. Registry
construction is atomic; an initialization failure cleans earlier module data in
reverse dependency order. Distinct registries have distinct persistent data.

Request initialization runs after global scope creation and before the main
script is compiled. It can read accepted INI settings and call registered PHP
functions, including the module's own functions. Initialize `*data` before a
callback that reads request userdata. Partial userdata is finalized if startup
fails. Functions declared in the main script are not available yet. Process
initialization and startup INI validation do not have a PHP execution context.

Every host operation returns a status. Check it and return errors from callbacks.
A pending PHP exception propagates without being replaced. Other callback failures
become a PHP `Error`. No C++ exception or Rust unwind may cross a callback boundary;
the host catches its own API panics and poisons the request. Return promptly on
`PHPRS_BAILOUT` so request abandonment can release suspended native stacks.

`phprs_env` and `phprs_value` are opaque integer handles. Environments belong to the
currently executing callback on its originating thread/fibre. Values expire when
that callback returns; an expired or foreign handle is rejected. `get_bytes`
returns binary data (including NULs), valid through the call scope even after the
value handle is released. `get_arg` includes signature defaults; `get_arg_count`
reports how many arguments the caller supplied.

Use `retain`, `retained_get` and `retained_release` for values needed by later
callbacks. These references belong to the module and request; they keep PHP
values alive until released or request end. Resolve a retained reference into a
new call-scoped handle before calling PHP. `call` accepts positional/named argument
arrays. Release native locks before calling it; callbacks may reenter the module
or suspend a fibre. `ref_set` checks all typed-property sources of a PHP reference.
`exception_get`, `exception_clear` and `exception_throw` support exception handling;
`throw_error` requires a loaded concrete Throwable class.

Declare classes with source containing empty concrete methods and a corresponding
method table. Allocation, clone and finalization hooks manipulate native data
only. They receive no environment and may not call the host API. `object_new`
runs a PHP constructor; `object_allocate` creates a class owned by the current
module without its constructor, including factory-only classes. `resource_attach`
transfers ownership only on success. Its finalizer receives the same pointer once;
on failure the caller still owns it. Finalizers must also handle NULL data left by
partial initialization. `resource_get` checks module ownership.

Object-owned PHP values belong in `resource_value_set` slots, which the collector
traces. For example, a resource's callback that captures its own object can be
collected as a cycle. A retained request reference intentionally roots that value
instead. `write_output` uses PHP output buffering and SAPI response handling.

INI descriptors support nullable binary defaults, PHP permissions and modification
stages. A NULL modification span means unset; an empty string has a non-NULL
pointer and zero length. `get_ini` reads accepted settings during request
initialization, before a PHP execution frame exists. `PHPRS_REJECTED` leaves runtime values unchanged. Shutdown forces restoration
of the accepted master even if a handler rejects it. Process initialization has
no PHP value operations; startup INI/request initialization cannot invoke PHP
until an execution frame exists. Use `module_data` for initialized dependency data.

Normal shutdown runs module shutdown/post-shutdown callbacks before closing
request state. Abandoning a VM or unwinding its host skips PHP cleanup, returns
through suspended callbacks with bailout set, and releases registered native
resources and request data. Native finalizers must never execute PHP. Persistent
data is released after its last registry/resource owner is gone.

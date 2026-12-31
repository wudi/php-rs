//! Isolated PHP interpreter threads for the PECL parallel API.
#![forbid(unsafe_code)]

mod channel;
pub(crate) mod events;
mod runtime;
mod sync;
mod transfer;

use crate::builtins::BuiltinClass;
use crate::builtins::extensions::ExtensionDefinition;
use crate::extension::{ClassDefinition, FunctionDefinition};
use crate::vm::Vm;
use crate::zval::Zval;

pub(crate) use channel::Channels;
pub(super) use channel::compare;
use channel::*;
use events::*;
use runtime::*;
use sync::*;

macro_rules! native_class {
    ($name:literal, $key:literal, $decl:literal, [$($method:literal => $handler:ident),* $(,)?] $(, create $create:ident)? $(, clone $clone:ident)?) => {
        ClassDefinition {
            name: $name,
            declaration: $decl,
            handlers: &BuiltinClass {
                no_clone: native_class!(@no_clone $($clone)?),
                $(create: Some($create),)?
                ..BuiltinClass::new($key, &[$(($method, $handler)),*])
            },
            clone: native_class!(@clone $($clone)?),
        }
    };
    (@no_clone) => { true };
    (@no_clone $clone:ident) => { false };
    (@clone) => { None };
    (@clone $clone:ident) => { Some($clone) };
}

macro_rules! error_class {
    ($ns:literal, $name:literal, $parent:literal, $key:literal) => {
        ClassDefinition {
            name: concat!($ns, "\\", $name),
            declaration: concat!(
                "namespace ",
                $ns,
                "; class ",
                $name,
                " extends \\",
                $parent,
                " {}"
            ),
            handlers: &BuiltinClass::new($key, &[]),
            clone: None,
        }
    };
}

const CLASSES: &[ClassDefinition] = &[
    error_class!("parallel", "Error", "Error", "parallel\\error"),
    error_class!(
        "parallel\\Runtime",
        "Error",
        "parallel\\Error",
        "parallel\\runtime\\error"
    ),
    error_class!(
        "parallel\\Runtime\\Error",
        "Bootstrap",
        "parallel\\Runtime\\Error",
        "parallel\\runtime\\error\\bootstrap"
    ),
    error_class!(
        "parallel\\Runtime\\Error",
        "Closed",
        "parallel\\Runtime\\Error",
        "parallel\\runtime\\error\\closed"
    ),
    error_class!(
        "parallel\\Runtime\\Error",
        "Killed",
        "parallel\\Runtime\\Error",
        "parallel\\runtime\\error\\killed"
    ),
    error_class!(
        "parallel\\Runtime\\Error",
        "IllegalFunction",
        "parallel\\Runtime\\Error",
        "parallel\\runtime\\error\\illegalfunction"
    ),
    error_class!(
        "parallel\\Runtime\\Error",
        "IllegalVariable",
        "parallel\\Runtime\\Error",
        "parallel\\runtime\\error\\illegalvariable"
    ),
    error_class!(
        "parallel\\Runtime\\Error",
        "IllegalParameter",
        "parallel\\Runtime\\Error",
        "parallel\\runtime\\error\\illegalparameter"
    ),
    error_class!(
        "parallel\\Runtime\\Error",
        "IllegalInstruction",
        "parallel\\Runtime\\Error",
        "parallel\\runtime\\error\\illegalinstruction"
    ),
    error_class!(
        "parallel\\Runtime\\Error",
        "IllegalReturn",
        "parallel\\Runtime\\Error",
        "parallel\\runtime\\error\\illegalreturn"
    ),
    error_class!(
        "parallel\\Future",
        "Error",
        "parallel\\Error",
        "parallel\\future\\error"
    ),
    error_class!(
        "parallel\\Future\\Error",
        "Killed",
        "parallel\\Error",
        "parallel\\future\\error\\killed"
    ),
    error_class!(
        "parallel\\Future\\Error",
        "Cancelled",
        "parallel\\Error",
        "parallel\\future\\error\\cancelled"
    ),
    error_class!(
        "parallel\\Future\\Error",
        "Foreign",
        "parallel\\Error",
        "parallel\\future\\error\\foreign"
    ),
    error_class!(
        "parallel\\Channel",
        "Error",
        "parallel\\Error",
        "parallel\\channel\\error"
    ),
    error_class!(
        "parallel\\Channel\\Error",
        "Existence",
        "parallel\\Channel\\Error",
        "parallel\\channel\\error\\existence"
    ),
    error_class!(
        "parallel\\Channel\\Error",
        "IllegalValue",
        "parallel\\Channel\\Error",
        "parallel\\channel\\error\\illegalvalue"
    ),
    error_class!(
        "parallel\\Channel\\Error",
        "Closed",
        "parallel\\Channel\\Error",
        "parallel\\channel\\error\\closed"
    ),
    error_class!(
        "parallel\\Sync",
        "Error",
        "parallel\\Error",
        "parallel\\sync\\error"
    ),
    error_class!(
        "parallel\\Sync\\Error",
        "IllegalValue",
        "parallel\\Sync\\Error",
        "parallel\\sync\\error\\illegalvalue"
    ),
    error_class!(
        "parallel\\Events",
        "Error",
        "parallel\\Error",
        "parallel\\events\\error"
    ),
    error_class!(
        "parallel\\Events\\Error",
        "Existence",
        "parallel\\Events\\Error",
        "parallel\\events\\error\\existence"
    ),
    error_class!(
        "parallel\\Events\\Error",
        "Timeout",
        "parallel\\Events\\Error",
        "parallel\\events\\error\\timeout"
    ),
    error_class!(
        "parallel\\Events\\Input",
        "Error",
        "parallel\\Error",
        "parallel\\events\\input\\error"
    ),
    error_class!(
        "parallel\\Events\\Input\\Error",
        "Existence",
        "parallel\\Events\\Input\\Error",
        "parallel\\events\\input\\error\\existence"
    ),
    error_class!(
        "parallel\\Events\\Input\\Error",
        "IllegalValue",
        "parallel\\Events\\Input\\Error",
        "parallel\\events\\input\\error\\illegalvalue"
    ),
    error_class!(
        "parallel\\Events\\Event",
        "Error",
        "parallel\\Error",
        "parallel\\events\\event\\error"
    ),
    ClassDefinition {
        name: "parallel\\Runtime\\Type\\Unavailable",
        declaration: r"namespace parallel\Runtime\Type; class Unavailable {}",
        handlers: &BuiltinClass::new("parallel\\runtime\\type\\unavailable", &[]),
        clone: None,
    },
    ClassDefinition {
        name: "parallel\\Runtime\\Object\\Unavailable",
        declaration: r"namespace parallel\Runtime\Object; class Unavailable {}",
        handlers: &BuiltinClass::new("parallel\\runtime\\object\\unavailable", &[]),
        clone: None,
    },
    native_class!(
        "parallel\\Runtime", "parallel\\runtime",
        r"namespace parallel;
          /** @not-serializable */
          final class Runtime {
              public function __construct(string $bootstrap = \UNKNOWN) {}
              public function run(\Closure $task, array $argv = \UNKNOWN): ?Future {}
              public function close(): void {}
              public function kill(): void {}
          }",
        ["__construct" => runtime_new, "run" => runtime_run, "close" => runtime_close, "kill" => runtime_kill]
    ),
    native_class!(
        "parallel\\Future", "parallel\\future",
        r"namespace parallel;
          /** @not-serializable */
          final class Future {
              public function __construct() {}
              public function value() {}
              public function done(): bool {}
              public function cancel(): bool {}
              public function cancelled(): bool {}
          }",
        ["__construct" => future_new, "value" => future_value, "done" => future_done,
         "cancel" => future_cancel, "cancelled" => future_cancelled]
    ),
    native_class!(
        "parallel\\Channel", "parallel\\channel",
        r"namespace parallel;
          /** @not-serializable */
          final class Channel {
              public const Infinite = -1;
              public function __construct(int $capacity = \UNKNOWN) {}
              public static function make(string $name, int $capacity = \UNKNOWN): Channel {}
              public static function open(string $name): Channel {}
              public function send($value): void {}
              public function recv() {}
              public function close(): void {}
              /** @tentative-return-type */
              public function __toString(): string {}
          }",
        ["__construct" => channel_new, "make" => channel_make, "open" => channel_open,
         "send" => channel_send, "recv" => channel_recv, "close" => channel_close,
         "__tostring" => channel_name], clone channel_clone
    ),
    native_class!(
        "parallel\\Events", "parallel\\events",
        r"namespace parallel;
          /** @not-serializable */
          final class Events implements \Countable {
              public function setInput(Events\Input $input): void {}
              public function addChannel(Channel $channel): void {}
              public function addFuture(string $name, Future $future): void {}
              public function remove(string $target): void {}
              public function setBlocking(bool $blocking): void {}
              public function setBlocker(callable $blocker): void {}
              public function setTimeout(int $timeout): void {}
              public function poll(): ?Events\Event {}
              /** @tentative-return-type */
              public function count(): int {}
          }",
        ["setinput" => events_input, "addchannel" => events_channel, "addfuture" => events_future,
         "remove" => events_remove, "setblocking" => events_blocking, "setblocker" => events_blocker,
         "settimeout" => events_timeout, "poll" => events_poll, "count" => events_count], create events_create
    ),
    ClassDefinition {
        name: "parallel\\Events\\Event",
        declaration: r"namespace parallel\Events;
          final class Event {
              public $type = null, $source = null, $object = null, $value = null;
              public function __construct() {}
          }",
        handlers: &BuiltinClass::new("parallel\\events\\event", &[("__construct", event_new)]),
        clone: None,
    },
    ClassDefinition {
        name: "parallel\\Events\\Event\\Type",
        declaration: r"namespace parallel\Events\Event;
          final class Type {
              public const Read = 1, Write = 2, Close = 3, Error = 4, Cancel = 5, Kill = 6;
          }",
        handlers: &BuiltinClass::new("parallel\\events\\event\\type", &[]),
        clone: None,
    },
    native_class!(
        "parallel\\Events\\Input", "parallel\\events\\input",
        r"namespace parallel\Events;
          /** @not-serializable */
          final class Input {
              public function add(string $target, $value): void {}
              public function remove(string $target): void {}
              public function clear(): void {}
          }",
        ["add" => input_add, "remove" => input_remove, "clear" => input_clear], create input_create
    ),
    native_class!(
        "parallel\\Sync", "parallel\\sync",
        r"namespace parallel;
          /** @not-serializable */
          final class Sync {
              public function __construct($value = \UNKNOWN) {}
              public function set($value) {}
              public function get() {}
              public function wait(): bool {}
              public function notify(bool $all = \UNKNOWN): bool {}
              public function __invoke(callable $block) {}
          }",
        ["__construct" => sync_new, "set" => sync_set, "get" => sync_get, "wait" => sync_wait,
         "notify" => sync_notify, "__invoke" => sync_invoke]
    ),
];

pub(super) const DEFINITION: ExtensionDefinition = ExtensionDefinition::new("parallel").with_info(|_, m| crate::builtins::ext_kit::info_rows(&[("parallel support", "enabled"), ("parallel version", m.version())]))
    .with_version(|| "1.2.16")
    .with_request_hooks(Some(runtime::request_start), None)
    .with_classes(CLASSES)
    .with_functions(&[
        FunctionDefinition {
            name: "parallel\\bootstrap",
            declaration: r"namespace parallel; function bootstrap(string $file) {}",
            handler: functional_bootstrap,
        },
        FunctionDefinition {
            name: "parallel\\run",
            declaration: r"namespace parallel; function run(\Closure $task, array $argv = \UNKNOWN): ?Future {}",
            handler: functional_run,
        },
        FunctionDefinition {
            name: "parallel\\count",
            declaration: r"namespace parallel; function count(): int {}",
            handler: functional_count,
        },
    ]);

fn error(vm: &mut Vm, class: &str, message: impl AsRef<str>) -> Zval {
    vm.throw_error(&format!("parallel\\{class}"), message);
    Zval::Null
}

fn object<T: crate::object::NativeData>(vm: &mut Vm, class: &[u8], data: T) -> Zval {
    let ce = vm
        .find_class_noload(class)
        .expect("registered parallel class");
    let object = vm.instantiate_raw(&ce);
    assert!(object.attach_native(data).is_ok());
    Zval::Obj(object)
}

pub(super) fn deny_access(vm: &mut Vm, object: &crate::object::ZObj, access: &str) -> bool {
    if object.ce().builtin.is_none()
        || !matches!(
            object.class_name().as_bytes(),
            b"parallel\\Runtime"
                | b"parallel\\Future"
                | b"parallel\\Channel"
                | b"parallel\\Events"
                | b"parallel\\Events\\Input"
                | b"parallel\\Sync"
        )
    {
        return false;
    }
    error(
        vm,
        "Error",
        format!(
            "{} objects do not support {access}",
            object.class_name().c_str()
        ),
    );
    true
}

pub(super) fn debug(
    vm: &mut Vm,
    object: &crate::object::ZObj,
) -> Option<Vec<(crate::array::Key, Zval, Option<String>)>> {
    let values = channel_debug(object)
        .or_else(|| sync_debug(vm, object))
        .or_else(|| future_debug(object))?;
    Some(
        values
            .into_iter()
            .map(|(key, value)| (crate::array::Key::Str(key.into()), value, None))
            .collect(),
    )
}

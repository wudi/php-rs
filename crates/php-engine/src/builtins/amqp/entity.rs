//! Behavior shared by `AMQPQueue` and `AMQPExchange`.

use crate::array::ZArray;
use crate::builtins::ext_kit::{CallArgs, arg, array_arg, int_arg, obj_arg, or_null, str_arg};
use crate::object::ZObj;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::helpers::{
    EXCHANGE_EX, QUEUE_EX, class_is, fail, flags, get_prop, handler, lookup, prop_array, prop_bool,
    prop_obj, prop_str, raw_key, set_prop, update_array,
};
use super::proto::{Bind, BindOp, Client, Result, Table};
use super::state::Handle;
use super::values::encode_arguments;

/// What distinguishes the two entity classes. `flags` lists the boolean
/// properties in wire order.
pub(super) struct Kind {
    class: &'static str,
    create: &'static str,
    flags: [(&'static [u8], i64); 4],
    bind: [(BindOp, &'static str); 2],
    structured: bool,
    bad_argument: &'static str,
}

pub(super) const QUEUE: &Kind = &Kind {
    class: QUEUE_EX,
    create: "Could not create queue.",
    flags: [
        (b"passive", flags::PASSIVE),
        (b"durable", flags::DURABLE),
        (b"exclusive", flags::EXCLUSIVE),
        (b"autoDelete", flags::AUTODELETE),
    ],
    bind: [
        (BindOp::QueueBind, "Could not bind queue."),
        (BindOp::QueueUnbind, "Could not unbind queue."),
    ],
    structured: true,
    bad_argument: "The value parameter must be of type bool, int, double, string, null, array, AMQPTimestamp, AMQPDecimal, or an implementation of AMQPValue.",
};

pub(super) const EXCHANGE: &Kind = &Kind {
    class: EXCHANGE_EX,
    create: "Could not create exchange.",
    flags: [
        (b"passive", flags::PASSIVE),
        (b"durable", flags::DURABLE),
        (b"autoDelete", flags::AUTODELETE),
        (b"internal", flags::INTERNAL),
    ],
    bind: [
        (BindOp::ExchangeBind, "Could not bind to exchange."),
        (BindOp::ExchangeUnbind, "Could not unbind from exchange."),
    ],
    structured: false,
    bad_argument: "The value parameter must be of type NULL, int, double or string.",
};

/// An entity whose channel was verified.
pub(super) struct Entity {
    pub o: ZObj,
    pub channel: ZObj,
    pub handle: Handle,
    kind: &'static Kind,
}

impl Entity {
    pub fn open(vm: &mut Vm, kind: &'static Kind, context: &str) -> Option<Self> {
        let o = vm.this()?;
        let channel = prop_obj(&o, b"channel");
        let handle = Handle::verify(vm, channel.as_ref(), context)?;
        Some(Self {
            o,
            channel: channel?,
            handle,
            kind,
        })
    }

    pub fn name(&self) -> ZStr {
        prop_str(&self.o, b"name")
    }

    pub fn run<R>(&self, vm: &mut Vm, op: impl FnOnce(&mut Client, u16) -> Result<R>) -> Option<R> {
        self.handle.run(vm, self.kind.class, op)
    }

    pub fn arguments(&self, vm: &mut Vm) -> Option<Table> {
        encode_arguments(vm, &self.handle, prop_array(&self.o, b"arguments").as_ref())
    }

    pub fn wire_flags(&self) -> u8 {
        (self.kind.flags.iter().enumerate())
            .filter(|(_, (prop, _))| prop_bool(&self.o, prop))
            .fold(0, |bits, (i, _)| bits | 1 << i)
    }
}

pub(super) fn construct(vm: &mut Vm, args: &CallArgs, kind: &Kind) -> Zval {
    if let (Some(o), Some(channel)) = (vm.this(), obj_arg(args, 0)) {
        set_prop(&o, b"arguments", ZArray::new());
        if Handle::verify(vm, Some(&channel), kind.create).is_some() {
            set_prop(&o, b"connection", get_prop(&channel, b"connection"));
            set_prop(&o, b"channel", channel);
        }
    }
    Zval::Null
}

pub(super) fn bind(vm: &mut Vm, args: &CallArgs, kind: &'static Kind, unbind: bool) -> Zval {
    let (op, context) = kind.bind[usize::from(unbind)];
    let mut run = || {
        let e = Entity::open(vm, kind, context)?;
        let arguments = encode_arguments(vm, &e.handle, array_arg(args, 2).as_ref())?;
        let (name, source, key) = (e.name(), str_arg(args, 0), str_arg(args, 1));
        let spec = Bind {
            dest: &name,
            source: &source,
            routing_key: &key,
            arguments: &arguments,
        };
        e.run(vm, |c, id| c.bind(id, op, spec))
    };
    run();
    Zval::Null
}

pub(super) fn get_flags(vm: &mut Vm, kind: &Kind) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Long(0);
    };
    (kind.flags.iter())
        .filter(|(prop, _)| prop_bool(&o, prop))
        .fold(0, |all, (_, flag)| all | flag)
        .into()
}

pub(super) fn set_flags(vm: &mut Vm, args: &CallArgs, kind: &Kind) -> Zval {
    if let Some(o) = vm.this() {
        let all = int_arg(args, 0, 0);
        for (prop, flag) in kind.flags {
            set_prop(&o, prop, all & flag != 0);
        }
    }
    Zval::Null
}

/// A string property, with the empty string reported as `null`.
pub(super) fn nonempty(vm: &Vm, prop: &[u8]) -> Zval {
    or_null(
        vm.this()
            .map(|o| prop_str(&o, prop))
            .filter(|s| !s.is_empty())
            .map(Zval::Str),
    )
}

pub(super) fn get_name(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    nonempty(vm, b"name")
}

fn argument(vm: &Vm, args: &CallArgs) -> Option<Zval> {
    lookup(&vm.this()?, b"arguments", &str_arg(args, 0))
}

pub(super) fn has_argument(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    argument(vm, args).is_some().into()
}

pub(super) fn get_argument(vm: &mut Vm, args: &CallArgs, kind: &Kind) -> Zval {
    argument(vm, args).unwrap_or_else(|| {
        let name = str_arg(args, 0);
        let message = [b"The argument \"", &name[..], b"\" does not exist"].concat();
        vm.throw_error_bytes(kind.class, &message);
        Zval::Null
    })
}

pub(super) fn set_argument(vm: &mut Vm, args: &CallArgs, kind: &Kind) -> Zval {
    let value = arg(args, 1);
    let accepted = match &value {
        Zval::Null | Zval::Bool(_) | Zval::Long(_) | Zval::Double(_) | Zval::Str(_) => true,
        Zval::Arr(_) => kind.structured,
        Zval::Obj(o) => kind.structured && class_is(o, b"amqpvalue"),
        _ => false,
    };
    if !accepted {
        return or_null(fail(vm, kind.class, kind.bad_argument));
    }
    if let Some(o) = vm.this() {
        let key = raw_key(&str_arg(args, 0));
        update_array(&o, b"arguments", |a| {
            a.set(key, value);
        });
    }
    Zval::Null
}

handler! {
    fn remove_argument(vm, args) {
        let key = raw_key(&str_arg(args, 0));
        update_array(&vm.this()?, b"arguments", |a| a.remove(&key));
        None
    }
}

/// Bind the shared handlers to one [`Kind`].
macro_rules! entity_handlers {
    ($kind:ident) => {
        mod shared {
            use $crate::builtins::amqp::entity as e;
            use $crate::builtins::ext_kit::CallArgs;
            use $crate::vm::Vm;
            use $crate::zval::Zval;

            pub fn construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
                e::construct(vm, args, e::$kind)
            }
            pub fn bind(vm: &mut Vm, args: &mut CallArgs) -> Zval {
                e::bind(vm, args, e::$kind, false)
            }
            pub fn unbind(vm: &mut Vm, args: &mut CallArgs) -> Zval {
                e::bind(vm, args, e::$kind, true)
            }
            pub fn get_flags(vm: &mut Vm, _: &mut CallArgs) -> Zval {
                e::get_flags(vm, e::$kind)
            }
            pub fn set_flags(vm: &mut Vm, args: &mut CallArgs) -> Zval {
                e::set_flags(vm, args, e::$kind)
            }
            pub fn get_argument(vm: &mut Vm, args: &mut CallArgs) -> Zval {
                e::get_argument(vm, args, e::$kind)
            }
            pub fn set_argument(vm: &mut Vm, args: &mut CallArgs) -> Zval {
                e::set_argument(vm, args, e::$kind)
            }
        }
        pub(super) use shared::*;
    };
}
pub(super) use entity_handlers;

//! `AMQPChannel`.

use std::rc::Rc;

use crate::array::ZArray;
use crate::builtins::ext_kit::{CallArgs, bool_arg, ini_int, int_arg, obj_arg, or_null, payload};
use crate::class::ClassEntry;
use crate::object::{Extra, ZObj};
use crate::vm::Vm;
use crate::zval::Zval;

use super::helpers::{
    CHANNEL_EX, CONNECTION_EX, fail, forward, handler, prop_long, set_prop, throw_amqp, throw_exact,
};
use super::proto::{Command, ErrorKind};
use super::state::{ChannelData, Handle, verified_link};

pub(super) fn create(_: &mut Vm, _: &Rc<ClassEntry>) -> Extra {
    payload(ChannelData::default())
}

fn this_handle(vm: &Vm) -> Option<Handle> {
    Handle::of(&vm.this()?)
}

handler! {
    fn construct(vm, args) {
        let o = vm.this()?;
        let connection = obj_arg(args, 0)?;
        set_prop(&o, b"consumers", ZArray::new());
        // A repeated constructor call replaces the previous channel.
        let previous = o
            .native(|d: &mut ChannelData| {
                d.deferred.clear();
                d.handle.take()
            })
            .flatten();
        if let Some(previous) = previous {
            let _ = previous.close();
        }
        for (prop, ini) in [
            ("prefetchCount", "amqp.prefetch_count"),
            ("prefetchSize", "amqp.prefetch_size"),
            ("globalPrefetchCount", "amqp.global_prefetch_count"),
            ("globalPrefetchSize", "amqp.global_prefetch_size"),
        ] {
            set_prop(&o, prop.as_bytes(), ini_int(vm, ini));
        }

        let link = verified_link(vm, Some(&connection), "Could not create channel.")?;
        set_prop(&o, b"connection", connection);
        let opened = link.borrow_mut().client_mut()?.channel_open();
        let (id, generation) = match opened {
            Ok(opened) => opened,
            Err(e) if e.kind == ErrorKind::Invalid => {
                throw_exact(vm, CHANNEL_EX, e);
                return None;
            }
            Err(e) => {
                throw_amqp(vm, CHANNEL_EX, e);
                return None;
            }
        };
        link.borrow_mut().attach(id, &o);
        let handle = Handle { link, id, generation };
        o.native(|d: &mut ChannelData| d.handle = Some(handle.clone()));
        let (size, count) = LOCAL.load(&o);
        apply(vm, &o, &handle, size, count, false)?;
        None
    }
}

pub(super) fn is_connected(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    this_handle(vm)
        .is_some_and(|h| h.is_open() && h.foreign_owner().is_none())
        .into()
}

pub(super) fn get_channel_id(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    or_null(this_handle(vm).map(|h| i64::from(h.id).into()))
}

handler! {
    fn close(vm, _args) {
        if let Err(e) = this_handle(vm)?.close() {
            throw_amqp(vm, CHANNEL_EX, e);
        }
        None
    }
}

// ---------------------------------------------------------------------------
// Prefetch
// ---------------------------------------------------------------------------

struct Prefetch {
    size: &'static str,
    count: &'static str,
}

const LOCAL: Prefetch = Prefetch {
    size: "prefetchSize",
    count: "prefetchCount",
};
const GLOBAL: Prefetch = Prefetch {
    size: "globalPrefetchSize",
    count: "globalPrefetchCount",
};

impl Prefetch {
    fn load(&self, o: &ZObj) -> (i64, i64) {
        (
            prop_long(o, self.size.as_bytes()),
            prop_long(o, self.count.as_bytes()),
        )
    }

    fn store(&self, o: &ZObj, size: i64, count: i64) {
        set_prop(o, self.size.as_bytes(), size);
        set_prop(o, self.count.as_bytes(), count);
    }
}

fn check_range(vm: &mut Vm, name: &str, value: i64, max: i64) -> Option<i64> {
    if (0..=max).contains(&value) {
        return Some(value);
    }
    fail(
        vm,
        CONNECTION_EX,
        format!("Parameter '{name}' must be between 0 and {max}."),
    )
}

fn check_size(vm: &mut Vm, name: &str, value: i64) -> Option<i64> {
    check_range(vm, name, value, i64::from(u32::MAX))
}

fn check_count(vm: &mut Vm, name: &str, value: i64) -> Option<i64> {
    check_range(vm, name, value, i64::from(u16::MAX))
}

fn send_qos(vm: &mut Vm, handle: &Handle, size: i64, count: i64, global: bool) -> Option<()> {
    handle.run(vm, CHANNEL_EX, |c, id| {
        c.qos(id, size as u32, count as u16, global)
    })
}

/// Local limits reset the global ones, so those are sent again.
fn apply(
    vm: &mut Vm,
    o: &ZObj,
    handle: &Handle,
    size: i64,
    count: i64,
    global: bool,
) -> Option<()> {
    send_qos(vm, handle, size, count, global)?;
    if !global {
        let (size, count) = GLOBAL.load(o);
        if size != 0 || count != 0 {
            send_qos(vm, handle, size, count, true)?;
        }
    }
    Some(())
}

handler! {
    fn qos(vm, args) {
        let size = check_size(vm, LOCAL.size, int_arg(args, 0, 0))?;
        let count = check_count(vm, LOCAL.count, int_arg(args, 1, 0))?;
        let scope = if bool_arg(vm, args, 2, false) { GLOBAL } else { LOCAL };
        let o = vm.this()?;
        let handle = Handle::verify_connection(vm, &o, "Could not set qos parameters.")?;
        scope.store(&o, size, count);
        let (size, count) = LOCAL.load(&o);
        apply(vm, &o, &handle, size, count, false)?;
        None
    }
}

/// Setting one limit clears the other.
fn set_one(vm: &mut Vm, args: &CallArgs, global: bool, is_size: bool, context: &str) -> Option<()> {
    let scope = if global { GLOBAL } else { LOCAL };
    let value = int_arg(args, 0, 0);
    let (size, count) = if is_size {
        (check_size(vm, scope.size, value)?, 0)
    } else {
        (0, check_count(vm, scope.count, value)?)
    };
    let o = vm.this()?;
    let handle = Handle::verify_connection(vm, &o, context)?;
    apply(vm, &o, &handle, size, count, global)?;
    scope.store(&o, size, count);
    None
}

fn command(vm: &mut Vm, command: Command, context: &str) -> Option<()> {
    let o = vm.this()?;
    Handle::verify(vm, Some(&o), context)?.run(vm, CHANNEL_EX, |c, id| c.command(id, command))
}

forward! {
    set_prefetch_count => |vm, args| set_one(vm, args, false, false, "Could not set prefetch count.");
    set_prefetch_size => |vm, args| set_one(vm, args, false, true, "Could not set prefetch size.");
    set_global_prefetch_count => |vm, args| set_one(vm, args, true, false, "Could not set global prefetch count.");
    set_global_prefetch_size => |vm, args| set_one(vm, args, true, true, "Could not set prefetch size.");
    start_transaction => |vm, _args| command(vm, Command::TxSelect, "Could not start the transaction.");
    commit_transaction => |vm, _args| command(vm, Command::TxCommit, "Could not start the transaction.");
    rollback_transaction => |vm, _args| command(vm, Command::TxRollback, "Could not rollback the transaction.");
    confirm_select => |vm, _args| command(vm, Command::ConfirmSelect, "Could not enable confirms mode.");
}

handler! {
    fn basic_recover(vm, args) {
        let requeue = bool_arg(vm, args, 0, true);
        let o = vm.this()?;
        Handle::verify(vm, Some(&o), "Could not redeliver unacknowledged messages.")?
            .run(vm, CHANNEL_EX, |c, id| c.recover(id, requeue))?;
        None
    }
}

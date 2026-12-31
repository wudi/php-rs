//! `AMQPQueue`.

use std::time::Duration;

use crate::builtins::ext_kit::{CallArgs, bool_arg, ini_int, int_arg, opt_int_arg, str_arg};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::entity::{Entity, QUEUE, entity_handlers};
use super::helpers::{
    AMQP_EX, QUEUE_EX, fail, flags, handler, lookup, opt_callback, prop_bool, prop_double,
    prop_obj, prop_opt_str, raw_key, set_prop, set_this_prop, throw_exact, update_array,
};
use super::proto::{Client, Result, timeout_opt};
use super::state::ChannelData;
use super::{envelope, events};

entity_handlers!(QUEUE);

fn open(vm: &mut Vm, context: &str) -> Option<Entity> {
    Entity::open(vm, QUEUE, context)
}

handler! {
    fn set_name(vm, args) {
        let name = str_arg(args, 0);
        if !(1..=255).contains(&name.len()) {
            return fail(
                vm,
                QUEUE_EX,
                "Invalid queue name given, must be between 1 and 255 characters long.",
            );
        }
        Some(set_this_prop(vm, b"name", name))
    }
}

/// Escape control bytes in a server-assigned name.
fn printable(name: Vec<u8>) -> Vec<u8> {
    let plain = |b: u8| b >= 32 && b != 127;
    if name.iter().all(|&b| plain(b)) {
        return name;
    }
    let mut out = Vec::with_capacity(name.len() + 8);
    for b in name {
        if plain(b) {
            out.push(b);
        } else {
            out.extend_from_slice(format!("\\{b:03o}").as_bytes());
        }
    }
    out
}

handler! {
    fn declare(vm, _args) {
        let q = open(vm, "Could not declare queue.")?;
        let arguments = q.arguments(vm)?;
        let (name, bits) = (q.name(), q.wire_flags());
        let (assigned, count) = q.run(vm, |c, id| c.queue_declare(id, &name, bits, &arguments))?;
        set_prop(&q.o, b"name", printable(assigned));
        Some(i64::from(count).into())
    }
}

handler! {
    fn delete(vm, args) {
        let q = open(vm, "Could not delete queue.")?;
        let all = int_arg(args, 0, 0);
        let bits = u8::from(all & flags::IFUNUSED != 0) | u8::from(all & flags::IFEMPTY != 0) << 1;
        let name = q.name();
        let count = q.run(vm, |c, id| c.queue_delete(id, &name, bits))?;
        Some(i64::from(count).into())
    }
}

handler! {
    fn purge(vm, _args) {
        let q = open(vm, "Could not purge queue.")?;
        let name = q.name();
        let count = q.run(vm, |c, id| c.queue_purge(id, &name))?;
        Some(i64::from(count).into())
    }
}

handler! {
    fn recover(vm, args) {
        let requeue = bool_arg(vm, args, 0, true);
        open(vm, "Could not recover messages.")?.run(vm, |c, id| c.recover(id, requeue))?;
        None
    }
}

fn settle(
    vm: &mut Vm,
    args: &CallArgs,
    context: &str,
    op: impl FnOnce(&mut Client, u16, u64, bool, bool) -> Result<()>,
) -> Zval {
    if let Some(q) = open(vm, context) {
        let tag = int_arg(args, 0, 0) as u64;
        let all = int_arg(args, 1, 0);
        let multiple = all & flags::MULTIPLE != 0;
        let requeue = all & flags::REQUEUE != 0;
        q.run(vm, |c, id| op(c, id, tag, multiple, requeue));
    }
    Zval::Null
}

pub(super) fn ack(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    settle(vm, args, "Could not ack message.", |c, id, tag, m, _| {
        c.ack(id, tag, m)
    })
}

pub(super) fn nack(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    settle(vm, args, "Could not nack message.", Client::nack)
}

pub(super) fn reject(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    settle(vm, args, "Could not reject message.", |c, id, tag, _, r| {
        c.reject(id, tag, r)
    })
}

fn receive_flags(vm: &Vm, args: &CallArgs, i: usize) -> i64 {
    opt_int_arg(args, i).unwrap_or_else(|| {
        if ini_int(vm, "amqp.auto_ack") != 0 {
            flags::AUTOACK
        } else {
            0
        }
    })
}

handler! {
    fn get(vm, args) {
        let q = open(vm, "Could not get messages from queue.")?;
        let auto_ack = receive_flags(vm, args, 0) & flags::AUTOACK != 0;
        let name = q.name();
        let delivery = q.run(vm, |c, id| c.basic_get(id, &name, auto_ack))??;
        envelope::envelope(vm, delivery)
    }
}

handler! {
    fn consume(vm, args) {
        let q = open(vm, "Could not get channel.")?;
        let all = receive_flags(vm, args, 1);
        if all & flags::JUST_CONSUME == 0 {
            let arguments = q.arguments(vm)?;
            let auto_ack = all & flags::AUTOACK != 0;
            let bits = u8::from(all & flags::NOLOCAL != 0)
                | u8::from(auto_ack) << 1
                | u8::from(prop_bool(&q.o, b"exclusive")) << 2;
            let (name, tag) = (q.name(), str_arg(args, 2));
            let tag = q
                .handle
                .try_run(|c, id| c.consume(id, &name, &tag, bits, &arguments))
                .map_err(|e| throw_exact(vm, QUEUE_EX, e))
                .ok()?;
            if lookup(&q.channel, b"consumers", &tag).is_some() {
                return fail(vm, AMQP_EX, "Duplicate consumer tag");
            }
            let stored = ZStr::from_slice(&tag);
            update_array(&q.channel, b"consumers", |a| {
                a.set(raw_key(&tag), q.o.clone().into());
            });
            if !auto_ack {
                q.channel.native(|d: &mut ChannelData| d.ack_consumers.push(tag));
            }
            set_prop(&q.o, b"consumerTag", stored);
        }
        let callback = opt_callback(args, 0)?;
        let nonblocking = all & flags::NB_CONSUME != 0;
        let timeout = if nonblocking {
            Some(Duration::ZERO)
        } else {
            prop_obj(&q.o, b"connection")
                .and_then(|c| timeout_opt(prop_double(&c, b"readTimeout")))
        };
        events::consume(vm, &q.channel, &q.handle, &callback, timeout, nonblocking);
        None
    }
}

handler! {
    fn cancel(vm, args) {
        let q = open(vm, "Could not cancel queue.")?;
        let own = prop_opt_str(&q.o, b"consumerTag");
        let mut tag = str_arg(args, 0);
        if tag.is_empty() {
            tag = own.clone().filter(|t| !t.is_empty())?;
        }
        let requeue = q
            .channel
            .native(|d: &mut ChannelData| d.ack_consumers.iter().any(|t| t[..] == tag[..]))
            .unwrap_or(false);
        let cancelled = q.run(vm, |c, id| c.cancel(id, &tag, requeue))?;
        if own.is_some_and(|own| own[..] == tag[..]) {
            set_prop(&q.o, b"consumerTag", Zval::Null);
        }
        q.channel
            .native(|d: &mut ChannelData| d.ack_consumers.retain(|t| *t != cancelled));
        update_array(&q.channel, b"consumers", |a| a.remove(&raw_key(&cancelled)));
        None
    }
}

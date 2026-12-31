//! Wait loops over the connection's event stream and callback dispatch.

use std::time::Duration;

use crate::builtins::ext_kit::{CallArgs, float_arg};
use crate::object::ZObj;
use crate::vm::Vm;
use crate::zval::Zval;

use super::envelope;
use super::helpers::{
    AMQP_EX, CHANNEL_EX, QUEUE_EX, alive, call, fail, handler, lookup, opt_callback, throw,
    throw_amqp, valid_timeout,
};
use super::proto::{Confirm, Delivery, Event, Returned, WRONG_METHOD, timeout_opt};
use super::state::{ChannelData, Handle, throw_foreign};

fn callback(channel: &ZObj, pick: fn(&ChannelData) -> &Option<Zval>) -> Option<Zval> {
    channel
        .native(|d: &mut ChannelData| pick(d).clone())
        .flatten()
}

fn unhandled(vm: &mut Vm, method: &str, setter: &str) -> bool {
    vm.notice(format!(
        "Unhandled basic.{method} method from server received. Use AMQPChannel::{setter}() to process it."
    ));
    false
}

/// Returns whether the wait loop should continue.
fn confirm(vm: &mut Vm, channel: &ZObj, c: Confirm) -> bool {
    let mut args = vec![(c.delivery_tag as i64).into(), c.multiple.into()];
    let (found, method) = match c.nack {
        None => (callback(channel, |d| &d.ack), "ack"),
        Some(requeue) => {
            args.push(requeue.into());
            (callback(channel, |d| &d.nack), "nack")
        }
    };
    match found {
        Some(cb) => call(vm, &cb, args),
        None => unhandled(vm, method, "setConfirmCallback"),
    }
}

fn returned(vm: &mut Vm, channel: &ZObj, r: Returned) -> bool {
    let Some(cb) = callback(channel, |d| &d.returned) else {
        return unhandled(vm, "return", "setReturnCallback");
    };
    let Some(props) = envelope::properties(vm, r.message.properties) else {
        return false;
    };
    let args = vec![
        i64::from(r.reply_code).into(),
        r.reply_text.into(),
        r.exchange.into(),
        r.routing_key.into(),
        props,
        r.message.body.into(),
    ];
    call(vm, &cb, args)
}

fn owner(handle: &Handle, id: u16) -> Option<ZObj> {
    handle.link.borrow().channel(id)
}

fn abort<T>(vm: &mut Vm, handle: &Handle, class: &str, message: impl AsRef<str>) -> Option<T> {
    if let Some(client) = handle.link.borrow_mut().client_mut() {
        client.abort();
    }
    fail(vm, class, message)
}

/// Handle an event for another channel. Returns the reason when the event
/// cannot be handled. A stop request from that channel's callback is ignored.
fn foreign(vm: &mut Vm, handle: &Handle, id: u16, event: Event) -> Option<Result<(), String>> {
    let Some(other) = owner(handle, id) else {
        return Some(Err("Channel mismatch".into()));
    };
    match event {
        Event::Confirm(c) => {
            other.native(|d: &mut ChannelData| d.deferred.push_back(c));
            Some(Ok(()))
        }
        Event::Return(r) => {
            returned(vm, &other, r);
            alive(vm).map(Ok)
        }
        other => Some(Err(unexpected(&other))),
    }
}

fn unexpected(event: &Event) -> String {
    format!(
        "An unexpected method was received 0x{:08X}\n",
        event.method().code()
    )
}

fn same_channel(channel: &ZObj, handle: &Handle) -> bool {
    channel
        .native(|d: &mut ChannelData| {
            d.handle
                .as_ref()
                .is_some_and(|h| h.generation == handle.generation)
        })
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// waitForConfirm / waitForBasicReturn
// ---------------------------------------------------------------------------

pub(super) fn wait_for_confirm(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    wait(vm, args, true);
    Zval::Null
}

pub(super) fn wait_for_return(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    wait(vm, args, false);
    Zval::Null
}

fn wait(vm: &mut Vm, args: &CallArgs, confirms: bool) -> Option<()> {
    let timeout = float_arg(args, 0, 0.0);
    if !valid_timeout(timeout) {
        return fail(
            vm,
            CHANNEL_EX,
            "Timeout must be greater than or equal to zero.",
        );
    }
    let timeout = timeout_opt(timeout);
    let channel = vm.this()?;
    let handle = Handle::verify(
        vm,
        Some(&channel),
        "Could not start wait loop for basic.return method.",
    )?;
    let (context, class) = if confirms {
        ("Could not wait for confirm methods.", CHANNEL_EX)
    } else {
        ("Could not wait for basic.return method.", QUEUE_EX)
    };
    loop {
        let current = Handle::verify(vm, Some(&channel), context)?;
        if current.generation != handle.generation {
            return fail(vm, CHANNEL_EX, "Channel changed during the callback.");
        }
        if confirms
            && let Some(c) = channel
                .native(|d: &mut ChannelData| d.deferred.pop_front())
                .flatten()
        {
            if !confirm(vm, &channel, c) {
                return None;
            }
            continue;
        }
        let (id, event) = match handle.try_run(|c, _| c.next_event(timeout)) {
            Ok(next) => next,
            Err(e) if e.is_timeout() => return fail(vm, QUEUE_EX, "Wait timeout exceed"),
            Err(e) => {
                throw_amqp(vm, class, e);
                return None;
            }
        };
        let keep_going = match event {
            Event::Closed(e) => {
                throw_amqp(vm, class, e);
                return None;
            }
            event if id != handle.id => {
                if foreign(vm, &handle, id, event)?.is_err() {
                    return abort(vm, &handle, AMQP_EX, WRONG_METHOD);
                }
                true
            }
            Event::Return(r) => returned(vm, &channel, r),
            Event::Confirm(c) if confirms => confirm(vm, &channel, c),
            _ => return abort(vm, &handle, AMQP_EX, WRONG_METHOD),
        };
        if !keep_going {
            return None;
        }
    }
}

// ---------------------------------------------------------------------------
// consume
// ---------------------------------------------------------------------------

pub(super) fn consume(
    vm: &mut Vm,
    channel: &ZObj,
    handle: &Handle,
    callback: &Zval,
    timeout: Option<Duration>,
    nonblocking: bool,
) -> Option<()> {
    loop {
        if !same_channel(channel, handle) || !handle.is_open() {
            return fail(
                vm,
                QUEUE_EX,
                "Channel was disconnected during the consume callback.",
            );
        }
        if let Some(pid) = handle.foreign_owner() {
            throw_foreign(vm, "Could not consume messages from queue.", pid);
            return None;
        }
        let (id, event) = match handle.try_run(|c, _| c.next_event(timeout)) {
            Ok(next) => next,
            Err(e) if e.is_timeout() => {
                if !nonblocking {
                    throw(vm, QUEUE_EX, "Consumer timeout exceed");
                }
                return None;
            }
            Err(e) => {
                throw_amqp(vm, QUEUE_EX, e);
                return None;
            }
        };
        let failure = match event {
            // The client already rejects channels above the negotiated limit.
            Event::Deliver(_) if id == 0 => {
                return abort(
                    vm,
                    handle,
                    QUEUE_EX,
                    "Received delivery on invalid channel 0",
                );
            }
            Event::Deliver(d) => {
                if !deliver(vm, handle, id, d, callback) {
                    return None;
                }
                continue;
            }
            Event::Closed(e) => {
                throw_amqp(vm, AMQP_EX, e);
                return None;
            }
            event if id != handle.id => foreign(vm, handle, id, event)?.err(),
            Event::Confirm(c) => {
                confirm(vm, channel, c);
                None
            }
            Event::Return(r) => {
                returned(vm, channel, r);
                None
            }
            other => Some(unexpected(&other)),
        };
        if let Some(message) = failure {
            return abort(vm, handle, AMQP_EX, message);
        }
        alive(vm)?;
    }
}

fn deliver(vm: &mut Vm, handle: &Handle, id: u16, d: Delivery, callback: &Zval) -> bool {
    let Some(owner) = owner(handle, id) else {
        throw(vm, QUEUE_EX, "Orphaned channel. Please, report a bug.");
        return false;
    };
    let queue = lookup(&owner, b"consumers", &d.consumer_tag);
    let Some(envelope) = envelope::envelope(vm, d) else {
        return false;
    };
    let Some(queue) = queue else {
        envelope::throw_orphaned(vm, envelope);
        return false;
    };
    call(vm, callback, vec![envelope, queue])
}

handler! {
    fn set_confirm_callback(vm, args) {
        let ack = opt_callback(args, 0);
        let nack = opt_callback(args, 1);
        let old = vm.this()?.native(|d: &mut ChannelData| {
            (std::mem::replace(&mut d.ack, ack), std::mem::replace(&mut d.nack, nack))
        });
        drop(old);
        None
    }
}

handler! {
    fn set_return_callback(vm, args) {
        let cb = opt_callback(args, 0);
        let old = vm
            .this()?
            .native(|d: &mut ChannelData| std::mem::replace(&mut d.returned, cb));
        drop(old);
        None
    }
}

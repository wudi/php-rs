//! `AMQPConnectionIO`: readiness and heartbeat access for event loops.

use std::os::fd::IntoRawFd;

use crate::builtins::ext_kit::CallArgs;
use crate::object::ZObj;
use crate::resource::SELECT_ONLY_STREAM;
use crate::vm::Vm;
use crate::zval::Zval;

use super::helpers::{CONNECTION_EX, handler, prop_obj, throw_amqp};
use super::state::{Link, link_of, verified_link};

fn connection(vm: &Vm) -> Option<ZObj> {
    prop_obj(&vm.this()?, b"connection")
}

fn link(vm: &Vm) -> Option<Link> {
    link_of(&connection(vm)?)
}

pub(super) fn construct(_: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Null
}

pub(super) fn has_buffered_input(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    link(vm)
        .is_some_and(|l| l.borrow().client().is_some_and(|c| c.has_buffered_input()))
        .into()
}

handler! {
    fn send_heartbeat(vm, _args) {
        let connection = connection(vm);
        let link = verified_link(vm, connection.as_ref(), "Could not send heartbeat.")?;
        let sent = link.borrow_mut().client_mut()?.send_heartbeat();
        if let Err(e) = sent {
            throw_amqp(vm, CONNECTION_EX, e);
        }
        None
    }
}

handler! {
    fn get_stream(vm, _args) {
        let tcp = link(vm)?.borrow().client()?.clone_tcp().ok()?;
        let shared = tcp.try_clone().ok()?;
        let sock = crate::net::adopt_fd(tcp.into_raw_fd());
        // The duplicate shares file status flags with the transport, which
        // expects a blocking socket.
        shared.set_nonblocking(false).ok()?;
        Some(crate::builtins::sockets::make_stream(
            vm,
            sock?,
            b"",
            SELECT_ONLY_STREAM,
            None,
            false,
        ))
    }
}

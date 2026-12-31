//! `AMQPExchange`.

use crate::array::ArrayHandle;
use crate::builtins::ext_kit::{CallArgs, array_arg, int_arg, str_arg};
use crate::vm::Vm;
use crate::zval::Zval;

use super::entity::{EXCHANGE, Entity, entity_handlers, nonempty};
use super::helpers::{
    CHANNEL_EX, EXCHANGE_EX, alive, array_get, fail, flags, handler, prop_str, set_this_prop,
    to_str,
};
use super::proto::{BasicProperties, Publish};
use super::values::encode_arguments;

entity_handlers!(EXCHANGE);

const PUBLISH: &str = "Could not publish to exchange.";

fn open(vm: &mut Vm, context: &str) -> Option<Entity> {
    Entity::open(vm, EXCHANGE, context)
}

handler! {
    fn set_name(vm, args) {
        let name = str_arg(args, 0);
        if name.len() > 255 {
            return fail(
                vm,
                EXCHANGE_EX,
                "Invalid exchange name given, must be less than 255 characters long.",
            );
        }
        Some(set_this_prop(vm, b"name", name))
    }
}

pub(super) fn get_type(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    nonempty(vm, b"type")
}

pub(super) fn set_type(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    set_this_prop(vm, b"type", str_arg(args, 0))
}

handler! {
    fn declare(vm, _args) {
        let e = open(vm, "Could not declare exchange.")?;
        for (prop, what) in [(&b"name"[..], "name"), (b"type", "type")] {
            if prop_str(&e.o, prop).is_empty() {
                return fail(
                    vm,
                    EXCHANGE_EX,
                    format!("Could not declare exchange. Exchanges must have a {what}."),
                );
            }
        }
        let arguments = e.arguments(vm)?;
        let (name, kind, bits) = (e.name(), prop_str(&e.o, b"type"), e.wire_flags());
        e.run(vm, |c, id| c.exchange_declare(id, &name, &kind, bits, &arguments))?;
        None
    }
}

handler! {
    fn delete(vm, args) {
        let e = open(vm, "Could not delete exchange.")?;
        let mut name = str_arg(args, 0);
        if name.is_empty() {
            name = e.name();
        }
        let if_unused = int_arg(args, 1, 0) & flags::IFUNUSED != 0;
        e.run(vm, |c, id| c.exchange_delete(id, &name, if_unused))?;
        None
    }
}

/// Reads publish attributes, stopping at the first exception.
struct Attributes<'a, 'v> {
    vm: &'a mut Vm<'v>,
    source: &'a ArrayHandle,
}

impl Attributes<'_, '_> {
    fn text(&mut self, key: &str, slot: &mut Option<Vec<u8>>) -> Option<()> {
        if let Some(value) = array_get(self.source, key) {
            let text = to_str(self.vm, &value)?;
            alive(self.vm)?;
            if !text.is_empty() {
                *slot = Some(text.to_vec());
            }
        }
        Some(())
    }

    fn int<T>(&mut self, key: &str, cast: fn(i64) -> T) -> Option<Option<T>> {
        let Some(value) = array_get(self.source, key) else {
            return Some(None);
        };
        let n = self.vm.to_long_cast(&value);
        alive(self.vm)?;
        Some(Some(cast(n)))
    }

    fn read(&mut self, p: &mut BasicProperties) -> Option<()> {
        self.text("content_type", &mut p.content_type)?;
        self.text("content_encoding", &mut p.content_encoding)?;
        self.text("message_id", &mut p.message_id)?;
        self.text("user_id", &mut p.user_id)?;
        self.text("app_id", &mut p.app_id)?;
        p.delivery_mode = self.int("delivery_mode", |n| n as u8)?;
        p.priority = self.int("priority", |n| n as u8)?;
        p.timestamp = self.int("timestamp", |n| n as u64)?;
        self.text("expiration", &mut p.expiration)?;
        self.text("type", &mut p.kind)?;
        self.text("reply_to", &mut p.reply_to)?;
        self.text("correlation_id", &mut p.correlation_id)
    }
}

handler! {
    fn publish(vm, args) {
        let mut e = open(vm, PUBLISH)?;
        let mut props = BasicProperties {
            content_type: Some(b"text/plain".to_vec()),
            ..BasicProperties::default()
        };
        if let Some(source) = array_arg(args, 3).filter(|a| !a.is_empty()) {
            Attributes { vm, source: &source }.read(&mut props)?;
            let current = open(vm, PUBLISH)?;
            if current.handle.generation != e.handle.generation {
                return fail(vm, CHANNEL_EX, "Channel changed during property conversion.");
            }
            e = current;
            if let Some(headers) = array_get(&source, "headers") {
                let headers = match headers {
                    Zval::Arr(a) => a,
                    other => {
                        let a = vm.convert_to_array(&other);
                        alive(vm)?;
                        ArrayHandle::new(a)
                    }
                };
                props.headers = encode_arguments(vm, &e.handle, Some(&headers))?;
            }
        }
        let (name, body, key) = (e.name(), str_arg(args, 0), str_arg(args, 1));
        let all = int_arg(args, 2, 0);
        let spec = Publish {
            exchange: &name,
            routing_key: &key,
            mandatory: all & flags::MANDATORY != 0,
            immediate: all & flags::IMMEDIATE != 0,
            props: &props,
            body: &body,
        };
        e.run(vm, |c, id| c.publish(id, spec))?;
        None
    }
}

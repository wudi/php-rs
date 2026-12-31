//! `AMQPBasicProperties` and `AMQPEnvelope`.

use crate::array::ZArray;
use crate::builtins::ext_kit::{CallArgs, arg, array_arg, int_arg, or_null, str_arg};
use crate::object::ZObj;
use crate::vm::Vm;
use crate::zval::Zval;

use super::helpers::{fill_slots, lookup, new_instance, set_prop};
use super::proto::{BasicProperties, Delivery};
use super::values::decode_table;

/// `AMQPBasicProperties` slots, in declaration and constructor order.
const PROPERTY_COUNT: usize = 14;
const HEADERS: usize = 2;
const DELIVERY_MODE: usize = 3;
const PRIORITY: usize = 4;

pub(super) fn props_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = vm.this() else {
        return Zval::Null;
    };
    let mut props = o.props.borrow_mut();
    props[HEADERS] = array_arg(args, HEADERS).map_or_else(|| ZArray::new().into(), Zval::Arr);
    props[DELIVERY_MODE] = int_arg(args, DELIVERY_MODE, 1).into();
    props[PRIORITY] = int_arg(args, PRIORITY, 0).into();
    for slot in (0..PROPERTY_COUNT).filter(|s| !(HEADERS..=PRIORITY).contains(s)) {
        let value = arg(args, slot);
        if !value.is_null() {
            props[slot] = value;
        }
    }
    Zval::Null
}

pub(super) fn envelope_construct(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    super::helpers::set_this_prop(vm, b"headers", ZArray::new())
}

fn header(vm: &Vm, args: &CallArgs) -> Option<Zval> {
    lookup(&vm.this()?, b"headers", str_arg(args, 0).as_bytes())
}

pub(super) fn get_header(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    or_null(header(vm, args))
}

pub(super) fn has_header(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    header(vm, args).is_some().into()
}

fn fill(vm: &mut Vm, o: &ZObj, p: BasicProperties) -> Option<()> {
    let headers = decode_table(vm, p.headers)?;
    let text = |v: Option<Vec<u8>>| or_null(v.map(Zval::from));
    fill_slots(
        o,
        0,
        [
            text(p.content_type),
            text(p.content_encoding),
            headers,
            i64::from(p.delivery_mode.unwrap_or(1)).into(),
            i64::from(p.priority.unwrap_or(0)).into(),
            text(p.correlation_id),
            text(p.reply_to),
            text(p.expiration),
            text(p.message_id),
            (p.timestamp.unwrap_or(0) as i64).into(),
            text(p.kind),
            text(p.user_id),
            text(p.app_id),
            text(p.cluster_id),
        ],
    );
    Some(())
}

pub(super) fn properties(vm: &mut Vm, props: BasicProperties) -> Option<Zval> {
    let o = new_instance(vm, b"AMQPBasicProperties")?;
    fill(vm, &o, props)?;
    Some(o.into())
}

pub(super) fn envelope(vm: &mut Vm, d: Delivery) -> Option<Zval> {
    let o = new_instance(vm, b"AMQPEnvelope")?;
    fill(vm, &o, d.message.properties)?;
    fill_slots(
        &o,
        PROPERTY_COUNT,
        [
            d.message.body.into(),
            d.consumer_tag.into(),
            (d.delivery_tag as i64).into(),
            d.redelivered.into(),
            d.exchange.into(),
            d.routing_key.into(),
        ],
    );
    Some(o.into())
}

pub(super) fn throw_orphaned(vm: &mut Vm, envelope: Zval) {
    let e = vm.new_exception(b"AMQPEnvelopeException", b"Orphaned envelope", 0);
    set_prop(&e, b"envelope", envelope);
    vm.throw(e);
}

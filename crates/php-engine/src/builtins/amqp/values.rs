//! Conversion between PHP values and AMQP field tables, plus the
//! `AMQPDecimal` and `AMQPTimestamp` value classes.

use crate::array::{ArrayHandle, Key, ZArray};
use crate::builtins::ext_kit::{CallArgs, float_arg, ini_int, int_arg, or_null, warn};
use crate::object::{SLOT_RO_INIT, ZObj};
use crate::vm::Vm;
use crate::zval::Zval;

use super::helpers::{
    AMQP_EX, CHANNEL_EX, CONNECTION_EX, VALUE_EX, alive, class_is, fail, fill_slots, handler,
    new_instance, prop_double, prop_long, throw,
};
use super::proto::{Field, Table};
use super::state::Handle;

const EXPONENT_MAX: i64 = 255;
const SIGNIFICAND_MAX: i64 = u32::MAX as i64;
const TIMESTAMP_MAX: f64 = 18_446_744_073_709_551_616.0;

fn init_readonly<const N: usize>(o: &ZObj, values: [Zval; N]) {
    fill_slots(o, 0, values);
    for slot in 0..N {
        o.set_slot_flag(slot, SLOT_RO_INIT);
    }
}

fn new_value<const N: usize>(vm: &mut Vm, class: &[u8], values: [Zval; N]) -> Option<Zval> {
    let o = new_instance(vm, class)?;
    init_readonly(&o, values);
    Some(Zval::Obj(o))
}

handler! {
    fn decimal_construct(vm, args) {
        let exponent = int_arg(args, 0, 0);
        let significand = int_arg(args, 1, 0);
        for (name, value, max) in [
            ("exponent", exponent, EXPONENT_MAX),
            ("significand", significand, SIGNIFICAND_MAX),
        ] {
            if value < 0 {
                return fail(vm, VALUE_EX, format!("Decimal {name} value must be unsigned."));
            }
            if value > max {
                return fail(
                    vm,
                    VALUE_EX,
                    format!("Decimal {name} value must be less than {max}."),
                );
            }
        }
        init_readonly(&vm.this()?, [exponent.into(), significand.into()]);
        None
    }
}

handler! {
    fn timestamp_construct(vm, args) {
        let timestamp = float_arg(args, 0, 0.0);
        let error = if timestamp.is_nan() {
            Some("The timestamp parameter must be a number.")
        } else if timestamp < 0.0 {
            Some("The timestamp parameter must be greater than 0.")
        } else if timestamp > TIMESTAMP_MAX {
            Some("The timestamp parameter must be less than 18446744073709551616.")
        } else {
            None
        };
        if let Some(error) = error {
            return fail(vm, VALUE_EX, error);
        }
        init_readonly(&vm.this()?, [timestamp.floor().into()]);
        None
    }
}

pub(super) fn timestamp_to_string(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let value = vm.this().map_or(0.0, |o| prop_double(&o, b"timestamp"));
    format!("{value:.0}").into()
}

pub(super) fn to_amqp_value(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    or_null(vm.this().map(Zval::Obj))
}

// ---------------------------------------------------------------------------
// PHP to AMQP
// ---------------------------------------------------------------------------

/// Convert `array` and confirm that `handle` survived any user code.
pub(super) fn encode_arguments(
    vm: &mut Vm,
    handle: &Handle,
    array: Option<&ArrayHandle>,
) -> Option<Table> {
    let table = encode_table(vm, array)?;
    recheck(vm, handle, "Channel changed during argument conversion.")?;
    Some(table)
}

pub(super) fn recheck(vm: &mut Vm, handle: &Handle, changed: &str) -> Option<()> {
    if !handle.is_open() {
        return fail(vm, CHANNEL_EX, changed);
    }
    if handle.foreign_owner().is_some() {
        return fail(
            vm,
            CONNECTION_EX,
            "Cannot use the parent connection after fork.",
        );
    }
    Some(())
}

pub(super) fn encode_table(vm: &mut Vm, array: Option<&ArrayHandle>) -> Option<Table> {
    match array {
        Some(array) if !array.is_empty() => {
            let limit = ini_int(vm, "amqp.serialization_depth");
            Encoder { vm, limit }.table(array, 0)
        }
        _ => Some(Table::new()),
    }
}

struct Encoder<'a, 'v> {
    vm: &'a mut Vm<'v>,
    limit: i64,
}

fn key_bytes(key: &Key) -> Vec<u8> {
    match key {
        Key::Int(n) => n.to_string().into_bytes(),
        Key::Str(s) => s.as_bytes().to_vec(),
    }
}

impl Encoder<'_, '_> {
    fn warn(&mut self, message: &[u8]) -> Option<()> {
        warn(self.vm, message);
        alive(self.vm)
    }

    fn table(&mut self, array: &ArrayHandle, depth: i64) -> Option<Table> {
        let mut table = Table::with_capacity(array.len());
        array
            .try_for_each_entry(|key, value| {
                if let (Key::Int(n), 0) = (key, depth) {
                    let message = format!("Ignoring non-string header field '{}'", *n as u64);
                    return self.warn(message.as_bytes()).ok_or(());
                }
                let key = key_bytes(key);
                if key.len() > 255 || key.contains(&0) {
                    throw(
                        self.vm,
                        AMQP_EX,
                        "AMQP table keys must fit in a short string and cannot contain NUL.",
                    );
                    return Err(());
                }
                if let Some(field) = self.value(value, &key, depth + 1).ok_or(())? {
                    table.push((key, field));
                }
                Ok(())
            })
            .ok()?;
        Some(table)
    }

    fn container(&mut self, array: &ArrayHandle, depth: i64) -> Option<Field> {
        let is_list = array
            .try_for_each_entry(|key, _| match key {
                Key::Int(_) => Ok(()),
                Key::Str(_) => Err(()),
            })
            .is_ok();
        if !is_list {
            return self.table(array, depth).map(Field::Table);
        }
        let mut items = Vec::with_capacity(array.len());
        array
            .try_for_each_entry(|key, value| {
                items.extend(self.value(value, key_bytes(key), depth).ok_or(())?);
                Ok::<_, ()>(())
            })
            .ok()?;
        Some(Field::Array(items))
    }

    /// `Some(None)` skips an unsupported value.
    fn value(&mut self, value: &Zval, key: impl AsRef<[u8]>, depth: i64) -> Option<Option<Field>> {
        if depth as u64 > self.limit as u64 {
            let message = format!(
                "Maximum serialization depth of {} reached while serializing value",
                self.limit
            );
            return fail(self.vm, AMQP_EX, message);
        }
        let unsupported = match value {
            Zval::Ref(_) | Zval::Indirect(_) => return self.value(&value.deref(), key, depth),
            Zval::Bool(b) => return Some(Some(Field::Bool(*b))),
            Zval::Long(n) => return Some(Some(Field::I64(*n))),
            Zval::Double(d) => return Some(Some(Field::F64(*d))),
            Zval::Str(s) => return Some(Some(Field::LongStr(s.as_bytes().to_vec()))),
            Zval::Null | Zval::Undef => return Some(Some(Field::Void)),
            Zval::Arr(a) => return self.container(a, depth + 1).map(Some),
            Zval::Obj(o) => {
                if class_is(o, b"amqptimestamp") {
                    // Saturating conversion maps 2^64 to u64::MAX.
                    let t = prop_double(o, b"timestamp") as u64;
                    return Some(Some(Field::Timestamp(t)));
                }
                if class_is(o, b"amqpdecimal") {
                    return Some(Some(Field::Decimal {
                        exponent: prop_long(o, b"exponent") as u8,
                        significand: prop_long(o, b"significand") as u32,
                    }));
                }
                if class_is(o, b"amqpvalue") {
                    let converted = self
                        .vm
                        .call_method_by_name(value, b"toamqpvalue", Vec::new());
                    alive(self.vm)?;
                    return self.value(&or_null(converted), key, depth + 1);
                }
                "object"
            }
            Zval::Resource(_) => "resource",
        };
        let message = [
            b"Ignoring field '",
            key.as_ref(),
            b"' due to unsupported value type (",
            unsupported.as_bytes(),
            b")",
        ]
        .concat();
        self.warn(&message)?;
        Some(None)
    }
}

// ---------------------------------------------------------------------------
// AMQP to PHP
// ---------------------------------------------------------------------------

pub(super) fn decode_table(vm: &mut Vm, table: Table) -> Option<Zval> {
    if table.is_empty() {
        return Some(ZArray::new().into());
    }
    let limit = ini_int(vm, "amqp.deserialization_depth");
    Decoder { vm, limit }.table(table, 0)
}

struct Decoder<'a, 'v> {
    vm: &'a mut Vm<'v>,
    limit: i64,
}

impl Decoder<'_, '_> {
    fn table(&mut self, table: Table, depth: i64) -> Option<Zval> {
        let mut out = ZArray::with_capacity(table.len());
        for (key, field) in table {
            out.set(Key::from_bytes(&key), self.value(field, depth + 1)?);
        }
        Some(out.into())
    }

    fn value(&mut self, field: Field, depth: i64) -> Option<Zval> {
        if depth as u64 > self.limit as u64 {
            let message = format!(
                "Maximum deserialization depth limit of {} reached while deserializing value",
                self.limit
            );
            return fail(self.vm, AMQP_EX, message);
        }
        Some(match field {
            Field::Bool(v) => v.into(),
            Field::I8(v) => i64::from(v).into(),
            Field::U8(v) => i64::from(v).into(),
            Field::I16(v) => i64::from(v).into(),
            Field::U16(v) => i64::from(v).into(),
            Field::I32(v) => i64::from(v).into(),
            Field::U32(v) => i64::from(v).into(),
            Field::I64(v) => v.into(),
            Field::F32(v) => f64::from(v).into(),
            Field::F64(v) => v.into(),
            Field::LongStr(v) => v.into(),
            Field::Void => Zval::Null,
            Field::Array(items) => {
                let mut out = ZArray::with_capacity(items.len());
                for item in items {
                    out.push(self.value(item, depth + 1)?);
                }
                out.into()
            }
            Field::Table(table) => self.table(table, depth)?,
            Field::Timestamp(v) => new_value(self.vm, b"AMQPTimestamp", [(v as f64).into()])?,
            Field::Decimal {
                exponent,
                significand,
            } => new_value(
                self.vm,
                b"AMQPDecimal",
                [i64::from(exponent).into(), i64::from(significand).into()],
            )?,
        })
    }
}

//! Ds\Pair methods.

use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::object::ZObj;
use crate::vm::Vm;
use crate::zval::Zval;

use crate::builtins::{arg, this_obj};

fn pair_prop(o: &ZObj, slot: usize) -> Zval {
    o.props
        .borrow()
        .get(slot)
        .map(|v| v.deref())
        .unwrap_or(Zval::Null)
}

fn pair_set(o: &ZObj, slot: usize, value: Zval) {
    if let Some(v) = o.props.borrow_mut().get_mut(slot) {
        *v = value;
    }
    o.set_slot_flag(slot, crate::object::SLOT_RO_INIT);
}

pub(super) fn pair_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    pair_set(&o, 0, arg(args, 0));
    pair_set(&o, 1, arg(args, 1));
    Zval::Null
}

pub(super) fn pair_to_array(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let mut a = ZArray::new();
    a.set(Key::from_bytes(b"key"), pair_prop(&o, 0));
    a.set(Key::from_bytes(b"value"), pair_prop(&o, 1));
    Zval::arr(a)
}

pub(super) fn pair_unserialize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(o) = this_obj(vm) else {
        return Zval::Null;
    };
    let data = arg(args, 0);
    let Zval::Arr(a) = data else {
        return Zval::Null;
    };
    if let Some(k) = a.get_str(b"key") {
        pair_set(&o, 0, k.deref());
    }
    if let Some(v) = a.get_str(b"value") {
        pair_set(&o, 1, v.deref());
    }
    Zval::Null
}

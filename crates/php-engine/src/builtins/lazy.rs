//! Lazy objects (`Zend/zend_lazy_objects.c`, GH-8910).
//!
//! A lazy object is a normal object whose declared properties are all
//! `Undef` with the `LAZY` slot flag until someone observes them. There are
//! two strategies:
//!
//! - ghost: initializes in place; the initializer writes to this object.
//! - proxy: the initializer returns a separate real instance, and every
//!   property access is forwarded to it once initialized.
//!
//! The per-object state lives in [`LazyInfo`] (not in the property table) so
//! that a proxy can hold the real instance.

use crate::array::BoxArray;
use std::cell::RefCell;
use std::rc::Rc;

use crate::class::{ClassEntry, cflags};
use crate::object::{SLOT_LAZY, ZObj, oflags};
use crate::vm::Vm;
use crate::zval::Zval;

/// `ZEND_LAZY_OBJECT_*` user options (the strategy bits are internal).
pub mod options {
    pub const SKIP_INITIALIZATION_ON_SERIALIZE: i64 = 1 << 3;
    pub const SKIP_DESTRUCTOR: i64 = 1 << 4;
    pub const USER_MASK: i64 = SKIP_INITIALIZATION_ON_SERIALIZE | SKIP_DESTRUCTOR;
}

pub struct LazyInfo {
    /// the initializer callable, as passed (ReflectionClass::getLazyInitializer)
    pub initializer: Zval,
    /// `ZEND_LAZY_OBJECT_*` flags, including the strategy bits
    pub flags: u8,
    /// an uninitialized object's lazily-initialized property count
    pub lazy_props: u32,
    /// an initialized proxy's real instance
    pub instance: Option<ZObj>,
}

impl LazyInfo {
    pub fn skip_on_serialize(&self) -> bool {
        self.flags as i64 & options::SKIP_INITIALIZATION_ON_SERIALIZE != 0
    }
}

thread_local! {
    /// `EG(lazy_objects_store).infos`, keyed by object handle
    static INFOS: RefCell<Vec<(u32, Rc<RefCell<LazyInfo>>)>> =
        const { RefCell::new(Vec::new()) };
}

fn store_set(handle: u32, info: Rc<RefCell<LazyInfo>>) {
    INFOS.with(|s| {
        let mut s = s.borrow_mut();
        match s.iter_mut().find(|(h, _)| *h == handle) {
            Some(e) => e.1 = info,
            None => s.push((handle, info)),
        }
    });
}

pub fn info(o: &ZObj) -> Option<Rc<RefCell<LazyInfo>>> {
    INFOS.with(|s| {
        s.borrow()
            .iter()
            .find(|(h, _)| *h == o.handle())
            .map(|e| e.1.clone())
    })
}

/// `zend_lazy_object_del_info`
pub fn del_info(o: &ZObj) {
    del_handle(o.handle());
}

/// `zend_lazy_object_initialized`: the UNINITIALIZED flag is gone. An
/// initialized proxy keeps LAZY_PROXY, so it still forwards every slot access
/// to its real instance.
pub fn initialized(o: &ZObj) -> bool {
    o.flags() & oflags::LAZY_UNINIT == 0
}

/// `zend_object_is_lazy_uninitialized` (var_dump prefix, isUninitializedLazyObject).
pub fn is_lazy_uninit(o: &ZObj) -> bool {
    o.flags() & oflags::LAZY_UNINIT != 0
}

/// `zend_object_is_lazy`.
pub fn is_lazy(o: &ZObj) -> bool {
    o.flags() & (oflags::LAZY_UNINIT | oflags::LAZY_PROXY) != 0
}

/// `zend_lazy_object_must_init`: any lazy object, including an initialized
/// proxy, whose property accesses forward through `init_lazy`.
pub fn must_init(o: &ZObj) -> bool {
    is_lazy(o)
}

/// The real instance of an initialized proxy, or the object itself.
pub fn get_instance(o: &ZObj) -> ZObj {
    if o.flags() & oflags::LAZY_PROXY != 0
        && let Some(i) = info(o)
        && let Some(inst) = &i.borrow().instance
    {
        return inst.clone();
    }
    o.clone()
}

/// Follow initialized proxies to the underlying object (ghost or instance).
pub fn unwrap_instance(mut o: ZObj) -> ZObj {
    // the nesting is bounded by the number of proxies involved
    for _ in 0..64 {
        if o.flags() & oflags::LAZY_PROXY != 0
            && let Some(i) = info(&o)
            && let Some(inst) = i.borrow().instance.clone()
        {
            o = inst;
            continue;
        }
        return o;
    }
    o
}

fn class_can_be_lazy(ce: &ClassEntry) -> Result<(), String> {
    let is_internal =
        |c: &ClassEntry| c.flags & cflags::INTERNAL != 0 && c.lcname.as_bytes() != b"stdclass";
    if is_internal(ce) {
        return Err(format!(
            "Cannot make instance of internal class lazy: {} is internal",
            ce.name.c_str()
        ));
    }
    let mut p = ce.parent.clone();
    while let Some(parent) = p {
        if is_internal(&parent) {
            return Err(format!(
                "Cannot make instance of internal class lazy: {} inherits internal class {}",
                ce.name.c_str(),
                parent.name.c_str()
            ));
        }
        p = parent.parent.clone();
    }
    Ok(())
}

/// `zend_object_make_lazy`. `obj` is the object to reset, or `None` to create
/// one. Returns `None` with an exception set on error.
pub fn make_lazy(
    vm: &mut Vm,
    ce: &Rc<ClassEntry>,
    obj: Option<&ZObj>,
    initializer: Zval,
    flags: u8,
) -> Option<ZObj> {
    use options as op;
    if let Err(m) = class_can_be_lazy(ce) {
        vm.plain_error(m);
        return None;
    }
    let is_proxy = flags & STRATEGY_PROXY != 0;
    let mut lazy_props;

    let target = match obj {
        None => {
            if ce.flags
                & (cflags::INTERFACE
                    | cflags::TRAIT
                    | cflags::ENUM
                    | cflags::ABSTRACT
                    | cflags::IMPLICIT_ABSTRACT)
                != 0
            {
                // object_init_ex() produces the generated instantiation error
                vm.instantiate(ce)?;
                return None;
            }
            if !vm.ensure_class_constants(ce) {
                return None;
            }
            let o = vm.instantiate_raw(ce);
            lazy_props = 0;
            {
                let mut props = o.props.borrow_mut();
                let mut sflags = o.slot_flags.borrow_mut();
                for (i, info) in ce.slots.iter().enumerate() {
                    if i >= props.len() {
                        break;
                    }
                    props[i] = Zval::Undef;
                    sflags[i] = 0;
                    if !info.is_static() {
                        sflags[i] |= SLOT_LAZY;
                        lazy_props += 1;
                    }
                }
            }
            o
        }
        Some(o) => {
            // not resettable while being iterated
            if vm.obj_is_iterating(o) {
                vm.plain_error("Can not reset an object during property iteration");
                return None;
            }
            if is_lazy(o) {
                // an initialized proxy: drop its laziness first
                if !initialized(o) {
                    vm.plain_error("Object is already lazy");
                    return None;
                }
                // flag it non-lazy before releasing the instance, so a
                // destructor that reads/re-dumps the proxy sees a plain object
                o.clear_flag(oflags::LAZY_UNINIT | oflags::LAZY_PROXY);
                if let Some(i) = info(o)
                    && let Some(inst) = i.borrow_mut().instance.take()
                {
                    drop(inst);
                }
                del_info(o);
                // `zend_lazy_object_del_info` releases the instance, whose
                // destructor runs now (before the object is made lazy again)
                vm.run_dtors();
            } else {
                if info(o).is_some() {
                    // stale info: this object is being initialized right now
                    vm.plain_error("Can not reset an object while it is being initialized");
                    return None;
                }
                if flags as i64 & op::SKIP_DESTRUCTOR == 0
                    && o.flags() & oflags::DESTRUCTOR_CALLED == 0
                {
                    let has_dtor = ce.magic.dtor.is_some() || o.flags() & oflags::NATIVE_DTOR != 0;
                    if has_dtor {
                        o.set_flag(oflags::DESTRUCTOR_CALLED);
                        let keep = o.clone();
                        vm.call_destructor_now(&keep);
                        if vm.exception.is_some() {
                            return None;
                        }
                    }
                }
            }
            o.clear_flag(oflags::DESTRUCTOR_CALLED);
            // unset dynamic properties, then the *reflection class's* declared
            // ones. A sub-class instance keeps its own extra properties
            // (zend_object_make_lazy iterates reflection_ce's default props).
            // Zend keeps the properties table itself (`zend_hash_reverse_apply`
            // only removes entries), so a materialized table still counts.
            let mut dyn_props = o.dyn_props.borrow_mut();
            if let Some(d) = dyn_props.as_mut() {
                d.clear();
            }
            lazy_props = 0;
            {
                let mut props = o.props.borrow_mut();
                let mut sflags = o.slot_flags.borrow_mut();
                for i in 0..ce.slots.len().min(props.len()) {
                    let info = &ce.slots[i];
                    if info.is_static() {
                        continue;
                    }
                    // `zend_object_make_lazy` keeps an initialized readonly
                    // property as-is (a final class makes every one frozen):
                    // it cannot be written again, and Zend skips it
                    let frozen = !props[i].is_undef()
                        && info.is_readonly()
                        && (ce.flags & cflags::FINAL != 0
                            || info.flags & crate::func::acc::FINAL != 0);
                    if frozen {
                        sflags[i] = 0;
                        continue;
                    }
                    // a reference keeps its type sources: Zend resets the
                    // slot with zend_object_dtor_property, which drops them
                    if let Zval::Ref(r) = &props[i] {
                        r.0.sources.borrow_mut().clear();
                    }
                    if !props[i].is_undef() {
                        let _ = std::mem::take(&mut props[i]);
                    }
                    sflags[i] = SLOT_LAZY;
                    lazy_props += 1;
                }
            }
            o.clone()
        }
    };

    // An object with no lazy properties becomes non-lazy immediately; the
    // store entry is not created (zend_object_make_lazy returns early).
    if lazy_props == 0 {
        target.clear_flag(oflags::LAZY_UNINIT | oflags::LAZY_PROXY);
        return Some(target);
    }
    target.set_flag(oflags::LAZY_UNINIT | oflags::HAD_LAZY);
    if is_proxy {
        target.set_flag(oflags::LAZY_PROXY);
    }
    store_set(
        target.handle(),
        Rc::new(RefCell::new(LazyInfo {
            initializer,
            flags,
            lazy_props,
            instance: None,
        })),
    );
    Some(target)
}

pub const STRATEGY_PROXY: u8 = 1 << 0;
pub const STRATEGY_GHOST: u8 = 1 << 1;

/// `zend_lazy_object_realize`: all lazy properties were handled by hand.
pub fn realize(o: &ZObj) {
    o.clear_flag(oflags::LAZY_UNINIT | oflags::LAZY_PROXY);
    del_info(o);
}

/// `zend_lazy_object_decr_lazy_props`: true when this was the last one.
pub fn decr_lazy_props(o: &ZObj) -> bool {
    let Some(i) = info(o) else { return false };
    let mut i = i.borrow_mut();
    i.lazy_props = i.lazy_props.saturating_sub(1);
    i.lazy_props == 0
}

/// `zend_lazy_object_initialize_on_serialize`: false with the skip flag.
pub fn skip_on_serialize(o: &ZObj) -> bool {
    info(o).is_some_and(|i| i.borrow().skip_on_serialize())
}

/// `zend_lazy_object_mark_as_initialized`: defaults, no initializer call.
pub fn mark_as_initialized(vm: &mut Vm, o: &ZObj) -> Option<ZObj> {
    if !is_lazy(o) || initialized(o) {
        return Some(get_instance(o));
    }
    let ce = o.ce().clone();
    if !vm.ensure_class_constants(&ce) {
        return None;
    }
    o.clear_flag(oflags::LAZY_UNINIT | oflags::LAZY_PROXY);
    let defaults = ce.defaults.borrow().clone();
    {
        let mut props = o.props.borrow_mut();
        let mut sflags = o.slot_flags.borrow_mut();
        for (i, sf) in sflags.iter_mut().enumerate() {
            if *sf & SLOT_LAZY != 0 {
                if let Some(d) = defaults.get(i) {
                    props[i] = d.clone();
                }
                *sf &= !SLOT_LAZY;
            }
        }
    }
    del_info(o);
    Some(o.clone())
}

/// `zend_lazy_object_init`. Returns the object to keep using: the real
/// instance for a proxy, the object itself for a ghost.
pub fn init_lazy(vm: &mut Vm, o: &ZObj) -> Option<ZObj> {
    if !is_lazy(o) {
        return Some(o.clone());
    }
    // already-initialized proxy: return (and initialize) its instance
    if initialized(o) {
        let inst = get_instance(o);
        if must_init(&inst) {
            return init_lazy(vm, &inst);
        }
        return Some(inst);
    }
    if o.flags() & oflags::LAZY_PROXY != 0 {
        return init_proxy(vm, o);
    }
    init_ghost(vm, o)
}

/// `GC_DELREF(obj) == 0` at the exit of `zend_lazy_object_init*`: only the
/// reference held across the initializer is left, so the initializer dropped
/// every real one.
fn released_during_init(vm: &mut Vm, o: &ZObj) -> bool {
    if o.refcount() > 1 {
        return false;
    }
    vm.throw_error("Error", "Lazy object was released during initialization");
    true
}

fn init_proxy(vm: &mut Vm, o: &ZObj) -> Option<ZObj> {
    let Some(info) = info(o) else {
        return Some(o.clone());
    };
    let initializer = info.borrow().initializer.clone();
    // prevent reentrant initialization
    o.clear_flag(oflags::LAZY_UNINIT | oflags::LAZY_PROXY);
    let this = Zval::Obj(o.clone());
    let retval = vm.call_value(&initializer, vec![this]);
    let restore = |o: &ZObj| o.set_flag(oflags::LAZY_UNINIT | oflags::LAZY_PROXY);
    let Some(retval) = retval else {
        restore(o);
        released_during_init(vm, o);
        return None;
    };
    if vm.exception.is_some() {
        restore(o);
        released_during_init(vm, o);
        return None;
    }
    let real = match retval.deref() {
        Zval::Obj(r) => r,
        other => {
            restore(o);
            vm.type_error(format!(
                "Lazy proxy factory must return an instance of a class compatible with {}, {} returned",
                o.ce().name.c_str(),
                other.value_name()
            ));
            released_during_init(vm, o);
            return None;
        }
    };
    if !compatible(&real, o) {
        restore(o);
        vm.type_error(format!(
            "The real instance class {} is not compatible with the proxy class {}. \
             The proxy must be a instance of the same class as the real instance, \
             or a sub-class with no additional properties, and no overrides of \
             the __destructor or __clone methods.",
            real.ce().name.c_str(),
            o.ce().name.c_str()
        ));
        released_during_init(vm, o);
        return None;
    }
    if ZObj::ptr_eq(&real, o) || is_lazy(&real) {
        restore(o);
        vm.plain_error("Lazy proxy factory must return a non-lazy object");
        released_during_init(vm, o);
        return None;
    }
    {
        let mut i = info.borrow_mut();
        i.instance = Some(real.clone());
        i.initializer = Zval::Undef;
    }
    // re-set LAZY_PROXY (the reentrancy guard cleared it): every slot access
    // still goes through init_lazy, which now returns the real instance
    o.set_flag(oflags::LAZY_PROXY);
    o.clear_flag(oflags::LAZY_UNINIT);
    // drop the proxy's own properties: all accesses are delegated to the
    // backing instance from now on
    *o.dyn_props.borrow_mut() = None;
    // `obj->properties = NULL`: a later debug view rebuilds the table, and
    // the now-unset declared slots set HAS_EMPTY_IND (so they stop counting)
    o.clear_flag(oflags::PROPS_REBUILT | oflags::PROPS_EMPTY_IND);
    {
        let mut props = o.props.borrow_mut();
        let mut sflags = o.slot_flags.borrow_mut();
        let ce = o.ce().clone();
        for i in 0..ce.slots.len().min(props.len()) {
            // `zend_object_dtor_property`: an outside reference to the proxy's
            // slot loses this property's type source with it
            if let Zval::Ref(r) = &props[i] {
                r.0.sources
                    .borrow_mut()
                    .retain(|s| !crate::class::PropInfoRef::ptr_eq(s, &ce.slots[i]));
            }
            props[i] = Zval::Undef;
            sflags[i] = SLOT_LAZY;
        }
    }
    if released_during_init(vm, o) {
        return None;
    }
    Some(real)
}

fn compatible(real: &ZObj, lazy: &ZObj) -> bool {
    let rce = real.ce();
    let lce = lazy.ce();
    if Rc::ptr_eq(rce, lce) {
        return true;
    }
    if !lce.instance_of(rce) {
        return false;
    }
    // `ce.properties_info` count: the actual number of properties
    let count = |ce: &Rc<ClassEntry>| ce.props.iter().filter(|(_, p)| !p.is_static()).count();
    if count(lce) != count(rce) {
        return false;
    }
    // `ce->destructor == real->destructor && ce->clone == real->clone`
    let same = |a: &Option<crate::func::FuncRef>, b: &Option<crate::func::FuncRef>| match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => crate::func::FuncRef::ptr_eq(x, y),
        _ => false,
    };
    same(&lce.magic.dtor, &rce.magic.dtor) && same(&lce.magic.clone, &rce.magic.clone)
}

fn init_ghost(vm: &mut Vm, o: &ZObj) -> Option<ZObj> {
    let Some(info) = info(o) else {
        return Some(o.clone());
    };
    let initializer = info.borrow().initializer.clone();
    let ce = o.ce().clone();
    if !vm.ensure_class_constants(&ce) {
        return None;
    }
    // prevent reentrant initialization
    o.clear_flag(oflags::LAZY_UNINIT);
    // snapshot declared properties; initialize lazy ones to their defaults
    let snapshot = o.props.borrow().copy_values();
    let sflags_snapshot = o.slot_flags.borrow().clone();
    let dyn_snapshot = o.dyn_props.borrow().clone();
    let defaults = ce.defaults.borrow().clone();
    {
        let mut props = o.props.borrow_mut();
        let mut sflags = o.slot_flags.borrow_mut();
        for (i, sf) in sflags.iter_mut().enumerate() {
            if *sf & SLOT_LAZY != 0 {
                if let Some(d) = defaults.get(i) {
                    props[i] = d.clone();
                }
                // ZVAL_COPY_PROP: the default carries no IS_PROP_LAZY
                *sf &= !SLOT_LAZY;
            }
        }
    }
    let revert = |o: &ZObj| {
        *o.props.borrow_mut() = snapshot.copy_values();
        *o.slot_flags.borrow_mut() = sflags_snapshot.clone();
        *o.dyn_props.borrow_mut() = dyn_snapshot.clone();
        o.set_flag(oflags::LAZY_UNINIT);
        // `zend_lazy_object_revert_init`: a restored reference gets the
        // property's type source back, even if the initializer unset it
        let props = o.props.borrow();
        for (i, p) in props.iter().enumerate() {
            let Some(info) = ce.slots.get(i) else { break };
            if info.ty.is_none() {
                continue;
            }
            if let Zval::Ref(r) = p
                && !r
                    .0
                    .sources
                    .borrow()
                    .iter()
                    .any(|s| crate::class::PropInfoRef::ptr_eq(s, info))
            {
                r.0.sources.borrow_mut().push(info.clone());
            }
        }
    };

    let this = Zval::Obj(o.clone());
    let retval = vm.call_value(&initializer, vec![this]);
    let outcome = match retval {
        None => Err(()),
        Some(v) if vm.exception.is_some() => {
            let _ = v;
            Err(())
        }
        Some(v) => {
            if !matches!(v.deref(), Zval::Null) {
                revert(o);
                // `zval_ptr_dtor(&retval)` precedes the error: the returned
                // object's handle is freed before the exception allocates one
                drop(v);
                vm.type_error("Lazy object initializer must return NULL or no value");
                released_during_init(vm, o);
                return None;
            }
            Ok(())
        }
    };
    if outcome.is_err() {
        revert(o);
        released_during_init(vm, o);
        return None;
    }

    del_info(o);
    if released_during_init(vm, o) {
        return None;
    }
    Some(o.clone())
}

/// The first dynamic write during a ghost's initializer duplicates the
/// properties table `zend_lazy_object_init` addref'd; `zend_array_dup`
/// dereferences the indirect entries, so the copy's declared values stop
/// following their slots (`zend_std_get_properties_ex`).
pub fn freeze_props(o: &ZObj) {
    let f = o.flags();
    // a ghost is "info present, neither lazy flag set": both flags are
    // cleared for the duration of the initializer
    if f & (oflags::LAZY_UNINIT | oflags::LAZY_PROXY) != 0
        || f & (oflags::PROPS_REBUILT | oflags::PROPS_FROZEN) != oflags::PROPS_REBUILT
        || info(o).is_none()
    {
        return;
    }
    let ce = o.ce().clone();
    let mut entries = Vec::new();
    {
        let props = o.props.borrow();
        for info in &ce.slots {
            if info.is_virtual() {
                continue;
            }
            let v = &props[info.slot as usize];
            if !v.is_undef() {
                entries.push((
                    crate::array::Key::Str(crate::vm::objects::mangle_prop_name(info)),
                    v.clone(),
                ));
            }
        }
    }
    let mut d = o.dyn_props.borrow_mut();
    if let Some(old) = d.as_ref() {
        entries.extend(old.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    *d = Some(BoxArray::new(crate::array::ZArray::from_entries(entries)));
    drop(d);
    o.set_flag(oflags::PROPS_FROZEN);
}

/// `zend_lazy_object_get_properties`: initialization + the standard table.
pub fn lazy_properties(vm: &mut Vm, o: &ZObj, for_debug: bool) -> crate::array::ZArray {
    let Some(tmp) = init_lazy(vm, o) else {
        return crate::array::ZArray::new();
    };
    vm.object_std_props(&tmp, for_debug)
}

/// `php_var_dump_object_prefix`: the prefix shows while the object is lazy,
/// even after a proxy initialized.
pub fn var_dump_prefix(o: &ZObj) -> &'static str {
    if !is_lazy(o) {
        ""
    } else if o.flags() & oflags::LAZY_PROXY != 0 {
        "lazy proxy "
    } else {
        "lazy ghost "
    }
}

/// The `["instance" => ...]` debug table of an initialized proxy.
pub fn proxy_debug_info(o: &ZObj) -> Option<crate::array::ZArray> {
    if o.flags() & oflags::LAZY_PROXY == 0 || !initialized(o) {
        return None;
    }
    let mut a = crate::array::ZArray::new();
    a.set(
        crate::array::Key::Str(crate::zval::ZStr::from_slice(b"instance")),
        Zval::Obj(get_instance(o)),
    );
    Some(a)
}

/// The values a lazy object keeps alive for the cycle collector
/// (`zend_lazy_object_get_gc`).
pub fn gc_extra(handle: u32) -> Option<Zval> {
    let i = INFOS.with(|s| {
        s.borrow()
            .iter()
            .find(|(h, _)| *h == handle)
            .map(|e| e.1.clone())
    })?;
    let i = i.borrow();
    if let Some(inst) = &i.instance {
        return Some(Zval::Obj(inst.clone()));
    }
    Some(i.initializer.clone())
}

/// `zend_lazy_object_clone`.
pub fn clone_object(vm: &mut Vm, old: &ZObj) -> Option<ZObj> {
    if is_lazy_uninit(old) && init_lazy(vm, old).is_none() {
        // the clone handler must return an object; it is discarded because of
        // the pending exception
        let o = vm.instantiate_raw(old.ce());
        o.set_flag(oflags::DESTRUCTOR_CALLED);
        return Some(o);
    }
    if old.flags() & oflags::LAZY_PROXY == 0 {
        // an initialized ghost is a plain object now
        let inst = get_instance(old);
        return vm.clone_object_scoped(&inst, None);
    }
    // clone an initialized proxy: clone the proxy shell (no __clone) and the
    // real instance
    let ce = old.ce().clone();
    let old_info = info(old)?;
    let (initializer, flags, lazy_props) = {
        let i = old_info.borrow();
        (i.initializer.clone(), i.flags, i.lazy_props)
    };
    let new_proxy = vm.instantiate_raw(&ce);
    {
        // `Z_PROP_FLAG = IS_PROP_UNINIT | IS_PROP_LAZY` for every declared
        // property: the copied flags only cover the static-property indices
        // (the flags table is indexed by the static order), which reflection
        // never consults for instance slots
        let mut props = new_proxy.props.borrow_mut();
        let mut sflags = new_proxy.slot_flags.borrow_mut();
        for i in 0..ce.slots.len().min(props.len()) {
            props[i] = Zval::Undef;
            sflags[i] = SLOT_LAZY;
        }
    }
    let real = {
        let i = old_info.borrow();
        i.instance.clone()?
    };
    let new_real = vm.clone_object_scoped(&real, None)?;
    let _ = lazy_props;
    store_set(
        new_proxy.handle(),
        Rc::new(RefCell::new(LazyInfo {
            initializer,
            flags,
            lazy_props: 0,
            instance: Some(new_real),
        })),
    );
    new_proxy.set_flag(oflags::LAZY_PROXY | oflags::HAD_LAZY);
    new_proxy.clear_flag(oflags::LAZY_UNINIT);
    Some(new_proxy)
}

/// Drop the lazy store entry when an object is freed
/// (`zend_object_std_dtor`), before its handle can be reused.
pub fn del_handle(handle: u32) {
    // Take the entry out inside the borrow and drop it after: dropping it may
    // free the real instance, whose own ZObject::drop re-enters here. An
    // object can also be freed during thread-local teardown.
    let removed = INFOS.try_with(|s| {
        let mut s = s.try_borrow_mut().ok()?;
        let pos = s.iter().position(|(x, _)| *x == handle)?;
        Some(s.remove(pos).1)
    });
    drop(removed);
}

//! Magic method guards, lazy object forwarding and property hooks.

use std::rc::Rc;

use super::PropLookup;
use super::cache::cacheable_property_object;
use crate::class::{ClassEntry, PropInfoRef};
use crate::func::{FuncRef, acc};
use crate::object::ZObj;
use crate::vm::Vm;
use crate::zval::{ZRef, ZStr, Zval};

pub(super) const GUARD_GET: u8 = 1;
pub(super) const GUARD_SET: u8 = 2;
pub(super) const GUARD_ISSET: u8 = 4;
pub(super) const GUARD_UNSET: u8 = 8;

impl Vm<'_> {
    pub(super) fn guard_active(o: &ZObj, name: &[u8], kind: u8) -> bool {
        o.cold.borrow().as_ref().is_some_and(|c| {
            c.guards
                .iter()
                .any(|(n, k)| n.as_bytes() == name && k & kind != 0)
        })
    }

    pub(super) fn guard_set(o: &ZObj, name: &ZStr, kind: u8, on: bool) {
        let mut cold = o.cold.borrow_mut();
        if on {
            let g = &mut cold
                .get_or_insert_with(|| Box::new(crate::object::ObjectCold::default()))
                .guards;
            if let Some(e) = g.iter_mut().find(|(n, _)| n == name) {
                e.1 |= kind;
            } else {
                g.push((name.clone(), kind));
            }
        } else if let Some(c) = cold.as_mut() {
            let g = &mut c.guards;
            if let Some(i) = g.iter().position(|(n, _)| n == name) {
                g[i].1 &= !kind;
                if g[i].1 == 0 {
                    g.remove(i);
                }
            }
        }
    }

    pub(super) fn call_magic(
        &mut self,
        o: &ZObj,
        f: &FuncRef,
        name: &ZStr,
        kind: u8,
        args: Vec<Zval>,
    ) -> Option<Zval> {
        Self::guard_set(o, name, kind, true);
        let r = self.call_method_func(o.clone(), f.clone(), args);
        Self::guard_set(o, name, kind, false);
        r
    }

    /// The real instance of an initialized lazy proxy, when `o` has one.
    pub(super) fn lazy_proxy_instance(&self, o: &ZObj) -> Option<ZObj> {
        if o.flags() & crate::object::oflags::LAZY_PROXY == 0
            || !crate::builtins::lazy::initialized(o)
        {
            return None;
        }
        Some(crate::builtins::lazy::get_instance(o))
    }

    /// `forward_write_to_lazy_object`: initialize, then write to the real
    /// object. When the proxy's own `__set` is running, the instance's guard
    /// is set so its `__set` is not called a second time.
    pub(super) fn forward_lazy_write(
        &mut self,
        inst: &ZObj,
        name: &ZStr,
        v: Zval,
        scope: Option<&Rc<ClassEntry>>,
        strict: bool,
        guarded: bool,
    ) -> Option<Zval> {
        let use_guard =
            guarded && inst.ce().magic.set.is_some() && !Self::guard_active(inst, name, GUARD_SET);
        if !use_guard {
            return self.write_property_scoped(inst, name, v, scope, strict);
        }
        Self::guard_set(inst, name, GUARD_SET, true);
        let r = self.write_property_scoped(inst, name, v, scope, strict);
        Self::guard_set(inst, name, GUARD_SET, false);
        r
    }

    /// `lazy_object_must_init(obj) && (Z_PROP_FLAG_P(slot) & IS_PROP_LAZY)`:
    /// the slot named by a hooked property still needs initialization, and we
    /// are not inside that property's own hook.
    fn lazy_in_hook(&mut self, o: &ZObj, name: &ZStr) -> bool {
        self.in_property_hook(o, name, false)
    }

    /// The declared slot still carries `IS_PROP_LAZY`.
    pub(super) fn slot_lazy(o: &ZObj, info: &PropInfoRef) -> bool {
        o.slot_flag(info.slot as usize) & crate::object::SLOT_LAZY != 0
    }

    /// `must_init && (!prop_info || slot lazy)`: the read/write/unset paths
    /// initialize only a lazily-tracked slot; a slot handled by
    /// `skipLazyInitialization` acts like a normal uninitialized property.
    pub(super) fn must_init_slot(o: &ZObj, info: Option<&PropInfoRef>) -> bool {
        crate::builtins::lazy::must_init(o) && info.is_none_or(|i| Self::slot_lazy(o, i))
    }

    pub(super) fn read_hooked_property(
        &mut self,
        o: &ZObj,
        info: &PropInfoRef,
        name: &ZStr,
        is: bool,
    ) -> Zval {
        // std_read_property's uninit_error: a lazy backing slot that is
        // neither virtual nor in its own hook initializes the object first
        // (this runs before the get hook, as in std_read_property)
        if !info.is_virtual() && Self::must_init_slot(o, Some(info)) && !self.lazy_in_hook(o, name)
        {
            let Some(inst) = crate::builtins::lazy::init_lazy(self, o) else {
                return Zval::Null;
            };
            return self.read_property(&inst, name, None, is);
        }
        // inside its own get hook, the backing slot is accessed directly
        let in_hook = self.in_property_hook(o, name, false);
        match (&info.hooks[0], in_hook) {
            (Some(g), false) => {
                let ret_ref = g.returns_ref();
                let v = self
                    .call_method_func(o.clone(), g.clone(), Vec::new())
                    .unwrap_or(Zval::Null);
                // a `&get` hook's reference is read_property's result, so
                // `$o->p = &$r` and `$o->p[] = x` reach the backing slot
                if ret_ref && !matches!(v, Zval::Ref(_)) && !v.is_undef() {
                    return Zval::Ref(ZRef::new(v));
                }
                v
            }
            _ => {
                if info.is_virtual() && info.hooks[0].is_none() {
                    self.plain_error(format!(
                        "Property {}::${} is write-only",
                        o.class_name().c_str(),
                        name.to_string_lossy()
                    ));
                    return Zval::Null;
                }
                // `goto try_again` reaches `lazy_init`: a hook reading its own
                // backing slot on a lazy ghost initializes the object
                if Self::must_init_slot(o, Some(info)) {
                    let Some(inst) = crate::builtins::lazy::init_lazy(self, o) else {
                        return Zval::Null;
                    };
                    return self.read_property(&inst, name, None, is);
                }
                let v = o
                    .props
                    .borrow()
                    .get(info.slot as usize)
                    .cloned()
                    .unwrap_or(Zval::Undef);
                if v.is_undef() {
                    if !is && info.ty.is_some() {
                        self.plain_error(format!(
                            "Typed property {}::${} must not be accessed before initialization",
                            crate::class::class_by_id(info.ce).name.c_str(),
                            name.to_string_lossy()
                        ));
                    }
                    return Zval::Null;
                }
                // a backing slot holding a reference is returned as-is: the
                // get hook's by-ref return propagates it
                v
            }
        }
    }

    pub(super) fn write_hooked_property(
        &mut self,
        o: &ZObj,
        info: &PropInfoRef,
        name: &ZStr,
        v: Zval,
        scope: Option<&Rc<ClassEntry>>,
        site: Option<(usize, u32)>,
    ) -> Option<Zval> {
        let in_hook = self.in_property_hook(o, name, true);
        // std_write_property checks the set visibility before it calls
        // the set hook and before a plain backing-slot write
        if info.flags & acc::PPP_SET_MASK != 0 && !Self::has_set_access(info, scope) {
            self.asymmetric_visibility_error(info, "modify", scope);
            return None;
        }
        // Cache only the resolved declaration. The empty write
        // mask makes all plain-store consumers reject this entry.
        if let Some((fi, site)) = site
            && site != 0
            && let Some(setter) = &info.hooks[1]
            && (!in_hook || FuncRef::ptr_eq(self.frames[fi].func.as_func_ref(), setter))
            && !info.is_virtual()
            && cacheable_property_object(o)
            && o.ce()
                .slots
                .get(info.slot as usize)
                .is_some_and(|p| PropInfoRef::ptr_eq(p, info))
        {
            self.frames[fi].oa().unwrap().property_cache.insert(
                site,
                o.ce().id,
                scope.map(|s| s.id),
                info.slot,
            );
        }
        // a set hook runs on the lazy proxy shell without initializing it; the
        // hook's own backing-store write is what initializes the object
        match (&info.hooks[1], in_hook) {
            (Some(s), false) => {
                self.call_set_hook(o, s, v.clone())?;
                Some(v)
            }
            _ => {
                // std_write_property's lazy_init: a lazy backing slot
                // initializes the object before the (simple) write
                if !info.is_virtual() && Self::must_init_slot(o, Some(info)) {
                    let inst = crate::builtins::lazy::init_lazy(self, o)?;
                    return self.write_property_scoped(&inst, name, v, scope, false);
                }
                if info.is_virtual() && info.hooks[1].is_none() {
                    self.plain_error(format!(
                        "Property {}::${} is read-only",
                        o.class_name().c_str(),
                        name.to_string_lossy()
                    ));
                    return None;
                }
                let _ = scope;
                let v = match &info.ty {
                    Some(t) => self.coerce_prop_value(info, t, v)?,
                    None => v,
                };
                let i = info.slot as usize;
                Some(self.assign_to_declared_slot(o, i, v))
            }
        }
    }

    /// The parent-hook trampoline's `read_property`: it runs inside the hook
    /// of the overriding property, so the parent property's own hook would be
    /// re-entered; `should_call_hook` sees `$this` and skips it.
    pub(crate) fn read_backing_property(&mut self, o: &ZObj, name: &ZStr) -> Zval {
        let ce = o.ce().clone();
        match self.prop_lookup(&ce, name, Some(&ce)) {
            PropLookup::Hooked(info) => {
                if info.is_virtual() && info.hooks[0].is_none() {
                    self.plain_error(format!(
                        "Property {}::${} is write-only",
                        o.class_name().c_str(),
                        name.to_string_lossy()
                    ));
                    return Zval::Null;
                }
                let v = o
                    .props
                    .borrow()
                    .get(info.slot as usize)
                    .cloned()
                    .unwrap_or(Zval::Undef);
                if v.is_undef() {
                    if info.ty.is_some() {
                        self.plain_error(format!(
                            "Typed property {}::${} must not be accessed before initialization",
                            crate::class::class_by_id(info.ce).name.c_str(),
                            name.to_string_lossy()
                        ));
                    }
                    return Zval::Null;
                }
                v.deref()
            }
            _ => self.read_property(o, name, Some(&ce), false),
        }
    }

    /// The parent-hook trampoline's `write_property` (`should_call_hook`).
    pub(crate) fn write_backing_property(
        &mut self,
        o: &ZObj,
        name: &ZStr,
        v: Zval,
    ) -> Option<Zval> {
        let ce = o.ce().clone();
        match self.prop_lookup(&ce, name, Some(&ce)) {
            PropLookup::Hooked(info) => {
                if info.is_virtual() && info.hooks[1].is_none() {
                    self.plain_error(format!(
                        "Property {}::${} is read-only",
                        o.class_name().to_string_lossy(),
                        name.to_string_lossy()
                    ));
                    return None;
                }
                let v = match &info.ty {
                    Some(t) => self.coerce_prop_value(&info, t, v)?,
                    None => v,
                };
                Some(self.assign_to_declared_slot(o, info.slot as usize, v))
            }
            _ => self.write_property_scoped(o, name, v, Some(&ce), false),
        }
    }

    /// `is_in_hook`: the current frame is any hook of this property
    /// (`prop_info->prototype == parent_info->prototype`) whose `$this` is
    /// this object.
    pub(super) fn in_property_hook(&self, o: &ZObj, name: &[u8], _set: bool) -> bool {
        self.frames.iter().rev().take(8).any(|f| {
            f.func
                .hook
                .as_ref()
                .is_some_and(|(p, _)| p.as_bytes() == name)
                && f.this.as_ref().is_some_and(|t| {
                    ZObj::ptr_eq(t, o)
                        // a hook running on a lazy proxy's shell also suppresses
                        // the hook on the proxy's real instance
                        || self
                            .lazy_proxy_instance(t)
                            .is_some_and(|inst| ZObj::ptr_eq(&inst, o))
                })
        })
    }
}

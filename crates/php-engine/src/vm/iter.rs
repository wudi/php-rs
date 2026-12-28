//! foreach (`FE_RESET_*` / `FE_FETCH_*`).

#![forbid(unsafe_code)]

use crate::array::ArrayHandle;
use crate::class::PropInfoRef;
use std::rc::Rc;

use super::Vm;
use super::generator::GenState;
use crate::array::Key;
use crate::object::{IterHandle, ZObj};
use crate::opcode::{Op, Opcode, Operand};
use crate::zval::{ZRef, ZStr, Zval};

/// Native iterator adapters precede ordinary Iterator method dispatch.
fn call_iterator_method(vm: &mut Vm, object: &ZObj, name: &[u8]) -> Option<Zval> {
    if !object.ce().has_internal_handlers {
        return vm.call_method_by_name(&Zval::Obj(object.clone()), name, Vec::new());
    }
    if crate::builtins::datetime::is_period_iter(object) {
        return crate::builtins::datetime::period_iter_call(vm, object, name);
    }
    #[cfg(feature = "ext-intl")]
    if crate::builtins::intl::resourcebundle::is_rb_iter(object) {
        return crate::builtins::intl::resourcebundle::iter_call(vm, object, name);
    }
    if crate::builtins::pdo::is_pdo_iter(object) {
        return crate::builtins::pdo::iter_call(vm, object, name);
    }
    #[cfg(feature = "ext-mysqli")]
    if crate::builtins::mysqli::is_result_iter(object) {
        return crate::builtins::mysqli::iter_call(vm, object, name);
    }
    crate::builtins::spl_iterators::fe_call(vm, object, name)
}

/// One entry of an object's foreach key list: the property-table key, the
/// key the loop body sees, and the property info when it came from the
/// declared table (a dynamic property has none).
#[derive(Clone)]
pub struct PropKey {
    pub key: ZStr,
    pub display: ZStr,
    pub info: Option<crate::class::PropInfoRef>,
}

#[cfg(all(unix, feature = "ext-ev"))]
#[derive(Clone)]
pub struct EvForeachCursor(crate::builtins::ev::PropertyWalk);

#[derive(Clone)]
pub enum FeIter {
    /// The fetch owns the cursor while callbacks can reenter the VM. Keep
    /// its slot reserved without constructing a PHP array for each element.
    Fetching,
    /// by-value over an array snapshot
    Arr { arr: ArrayHandle, pos: usize },
    /// by-reference over the array held in `r`
    ArrRef {
        r: ZRef,
        by_ref: bool,
        pos: usize,
        generation: u32,
        foreach_epoch: u32,
        foreach_offset: i64,
        last_key: Option<Key>,
        /// `ZArray::iter_id` seen last. A function that replaced the whole
        /// table (array_splice) hands out a new id, and the cursor re-seeds
        /// from the table's internal pointer, as `hash_iterator_pos_ex`
        /// does when the array variable was reassigned.
        reset_seen: u64,
        /// `ZArray::shrink_gen` already applied to `pos`.
        shrink_seen: u32,
        /// `ZArray::splice_gen` already applied to `pos`.
        splice_seen: u32,
        /// Identity of the table the cursor is bound to (`Rc::as_ptr`).
        /// `hash_iterator_pos_ex` re-binds when the reference's array
        /// changes identity, seeding from that table's internal pointer.
        bound: usize,
    },
    /// Object properties (by value or by reference)
    Props {
        obj: ZObj,
        /// (table key, iteration key, declaring property if the entry came
        /// from the declared table)
        keys: Vec<PropKey>,
        pos: usize,
        by_ref: bool,
        /// PHP's `FE_FETCH_RW` warns on the next fetch when the result no
        /// longer holds an array or object; by-value `FE_FETCH_R` does not.
        checked: bool,
        /// For ordinary property tables, FE_RESET_RW's result holds the CV's
        /// reference, so FE_FETCH_RW can follow reassignment in the body.
        tracked: Option<ZRef>,
        /// the object the entries were built from (the proxy, not the real
        /// instance); weak so it does not outlive the loop's own reference
        src: crate::object::WeakZObj,
        /// Property hooks use a PHP iterator wrapper that owns its object.
        handle: Option<IterHandle>,
        #[cfg(all(unix, feature = "ext-ev"))]
        ev_walk: Option<EvForeachCursor>,
    },
    /// SplDoublyLinkedList's native iterator (own cursor)
    Dll {
        obj: ZObj,
        cur: Option<u64>,
        pos: i64,
        flags: i64,
        first: bool,
        /// the C-level wrapper's handle (`iterator_init`); dropped last
        /// so the wrapped object's handle is freed first, as in PHP
        h: IterHandle,
    },
    /// SPL array iterator: the object's own `ht_iter` position
    SplArr {
        obj: ZObj,
        by_ref: bool,
        first: bool,
        h: IterHandle,
    },
    /// SplFixedArray's own iterator: a private cursor over the live elements
    Fixed {
        obj: ZObj,
        pos: i64,
        first: bool,
        h: IterHandle,
    },
    #[cfg(not(target_os = "wasi"))]
    CData {
        obj: ZObj,
        current: Option<Zval>,
        pos: usize,
        len: usize,
        by_ref: bool,
        h: IterHandle,
    },
    /// PDO's C iterator: no user-visible InternalIterator wrapper.
    Pdo {
        obj: ZObj,
        ahead: Option<Zval>,
        pos: i64,
        first: bool,
        h: IterHandle,
    },
    #[cfg(feature = "ext-parallel")]
    ParallelEvents {
        obj: ZObj,
        current: Option<Zval>,
        position: i64,
        first: bool,
        h: IterHandle,
    },
    /// DOM's own C iterator (`php_dom_get_iterator`): foreach uses the class's
    /// get_iterator handler, so no visible InternalIterator is allocated.
    #[cfg(feature = "ext-libxml")]
    DomList {
        list: ZObj,
        index: i64,
        /// `iterator->curobj`
        current: Option<Zval>,
        first: bool,
        h: IterHandle,
    },
    /// Iterator object
    Iter {
        obj: ZObj,
        first: bool,
        h: Option<IterHandle>,
    },
    /// Generator
    Gen {
        obj: ZObj,
        first: bool,
        h: IterHandle,
    },
    /// WeakMap's own iterator (`weakmap_get_iterator`): a cursor over the
    /// live table, keys are objects
    WeakMap {
        obj: ZObj,
        pos: usize,
        by_ref: bool,
        h: IterHandle,
    },
}

impl Drop for FeIter {
    fn drop(&mut self) {
        if let FeIter::Arr { arr, .. } = self
            && ArrayHandle::strong_count(arr) > 1
        {
            crate::vm::gc::possible_array_roots(arr);
        }
    }
}

impl super::FrameCold {
    /// The common single loop can retire its cursor in place. Nested
    /// loops and reentry must preserve the order of all other cursors.
    #[inline]
    pub(super) fn remove_iter(&mut self, slot: u32) {
        match &*self.iters {
            [] => {}
            [(id, _)] => {
                if *id == slot {
                    self.iters.drop_last();
                }
            }
            _ => self.iters.retain(|(id, _)| *id != slot),
        }
    }
}

impl Vm<'_> {
    // Construct small cursors in their final buffer without passing a full
    // FeIter through the stack. Remove a previous cursor before publication.
    #[inline]
    fn set_iter_with(&mut self, fi: usize, slot: u32, init: impl FnOnce() -> FeIter) {
        let cold = self.frame_cold_mut(fi);
        cold.remove_iter(slot);
        cold.iters.push_with(|| (slot, init()));
    }

    fn set_iter(&mut self, fi: usize, slot: u32, it: FeIter) {
        self.set_iter_with(fi, slot, || it);
    }

    pub(crate) fn op_fe_reset(&mut self, fi: usize, op: &Op) {
        let Operand::Tmp(slot) = op.result else {
            return;
        };
        let by_ref = op.code == Opcode::FeResetRw;
        let raw = self.rd_raw(fi, op.op1);
        let (r, v) = match raw {
            Zval::Ref(r) => {
                let v = r.get();
                (Some(r), v)
            }
            v => {
                let v = if let Operand::Cv(i) = op.op1 {
                    if v.is_undef() {
                        self.undefined_cv(fi, i);
                        Zval::Null
                    } else {
                        v
                    }
                } else {
                    v
                };
                (None, v)
            }
        };
        match v {
            Zval::Arr(a) => {
                if a.is_empty() {
                    self.frames[fi].ip = op.jmp;
                    return;
                }
                if by_ref {
                    // FE_RESET_RW makes the CV itself a reference
                    // (vm_def.h:6985 `ZVAL_NEW_REF(array_ref, array_ref)`),
                    // so a later assignment to the variable is seen by the loop
                    let r = match r {
                        Some(r) => r,
                        None => {
                            let r = ZRef::new(Zval::Arr(a.clone()));
                            if let Operand::Cv(i) = op.op1 {
                                self.frames[fi].slots[i as usize] = Zval::Ref(r.clone());
                            }
                            r
                        }
                    };
                    let generation = a.generation();
                    // FE_RESET_RW's result is the reference itself, not a
                    // cursor value (vm_def.h:6988 `ZVAL_COPY_VALUE`).
                    self.set(fi, op.result, Zval::Ref(r.clone()));
                    self.set_iter(
                        fi,
                        slot,
                        FeIter::ArrRef {
                            r,
                            by_ref,
                            pos: 0,
                            generation,
                            foreach_epoch: a.foreach_epoch(),
                            foreach_offset: a.foreach_offset(),
                            last_key: None,
                            reset_seen: a.iter_id(),
                            shrink_seen: a.shrink_gen(),
                            splice_seen: a.splice_gen(),
                            bound: ArrayHandle::as_ptr(&a) as usize,
                        },
                    );
                } else {
                    self.set_iter_with(fi, slot, || FeIter::Arr { arr: a, pos: 0 });
                    self.frames[fi].slots[slot as usize] = Zval::Long(0);
                }
            }
            Zval::Obj(o) => {
                // User classes inherit this flag from native parents. A plain
                // class needs no native payload probes before getIterator().
                let native = o.ce().has_internal_handlers;
                #[cfg(not(target_os = "wasi"))]
                if native && o.ce().lcname.as_bytes() == b"ffi\\cdata" {
                    if let Some(len) = crate::builtins::ffi::iteration_len(self, &o) {
                        self.set_iter(
                            fi,
                            slot,
                            #[cfg(not(target_os = "wasi"))]
                            FeIter::CData {
                                obj: o,
                                current: None,
                                pos: 0,
                                len,
                                by_ref,
                                h: IterHandle::take(),
                            },
                        );
                    }
                    return;
                }
                #[cfg(feature = "ext-parallel")]
                if native
                    && o.ce().lcname.as_bytes() == b"parallel\\events"
                    && o.ce().builtin.is_some()
                {
                    use crate::builtins::parallel::events;
                    if !events::iterator_allowed(self, &o) {
                        return;
                    }
                    let h = IterHandle::take();
                    let event = events::poll(self, &o);
                    let current = matches!(event, Zval::Obj(_)).then_some(event);
                    self.set_iter(
                        fi,
                        slot,
                        FeIter::ParallelEvents {
                            obj: o,
                            current,
                            position: 0,
                            first: true,
                            h,
                        },
                    );
                    return;
                }
                if native && Self::is_generator(&o) {
                    // generator_get_iterator: by-ref iteration needs the
                    // generator function itself to yield by reference
                    if by_ref && !Self::gen_func(&o).is_some_and(|f| f.returns_ref()) {
                        self.throw_error(
                            "Exception",
                            "You can only iterate a generator by-reference if it declared that it yields by-reference",
                        );
                        return;
                    }
                    // rewind is legal while the generator is still at its first
                    // yield; `advanced` is set only by next/send/throw
                    if Self::gen_state(&o) == GenState::Finished {
                        self.throw_error(
                            "Exception",
                            "Cannot traverse an already closed generator",
                        );
                        return;
                    }
                    let h = IterHandle::take();
                    if Self::gen_state(&o) != GenState::Created && Self::gen_mark_advanced_peek(&o)
                    {
                        self.throw_error(
                            "Exception",
                            "Cannot rewind a generator that was already run",
                        );
                        return;
                    }
                    self.gen_ensure_initialized(&o);
                    if self.exception.is_some() {
                        return;
                    }
                    if Self::gen_state(&o) == GenState::Finished {
                        self.frames[fi].ip = op.jmp;
                        return;
                    }
                    self.set_iter(
                        fi,
                        slot,
                        FeIter::Gen {
                            obj: o,
                            first: true,
                            h,
                        },
                    );
                    return;
                }
                if native && crate::builtins::classobj::is_weakmap(&o) {
                    // weakmap_get_iterator: its own cursor, by-reference
                    // iteration makes the stored values references
                    if crate::builtins::classobj::iter_len(&o) == 0 {
                        self.frames[fi].ip = op.jmp;
                        return;
                    }
                    self.set_iter(
                        fi,
                        slot,
                        FeIter::WeakMap {
                            obj: o,
                            pos: 0,
                            by_ref,
                            h: IterHandle::take(),
                        },
                    );
                    return;
                }
                if native
                    && crate::builtins::spl_fixed::is_fixed(&o)
                    && !crate::builtins::spl_fixed::overrides(&o, b"getiterator")
                {
                    // spl_fixedarray_get_iterator: its own cursor, no by-ref
                    if by_ref {
                        self.plain_error("An iterator cannot be used with foreach by reference");
                        return;
                    }
                    if crate::builtins::spl_fixed::iter_at(&o, 0).is_none() {
                        self.frames[fi].ip = op.jmp;
                        return;
                    }
                    self.set_iter(
                        fi,
                        slot,
                        FeIter::Fixed {
                            obj: o,
                            pos: 0,
                            first: true,
                            h: IterHandle::take(),
                        },
                    );
                    return;
                }
                if native && crate::builtins::pdo::uses_native_iterator(o.ce()) {
                    if by_ref {
                        self.plain_error("An iterator cannot be used with foreach by reference");
                        return;
                    }
                    let h = IterHandle::take();
                    let ahead = crate::builtins::pdo::iter_fetch(self, &o);
                    if self.exception.is_some() {
                        return;
                    }
                    self.set_iter(
                        fi,
                        slot,
                        FeIter::Pdo {
                            obj: o,
                            ahead,
                            pos: 0,
                            first: true,
                            h,
                        },
                    );
                    return;
                }
                if o.ce().is_subclass_of_name(b"traversable") {
                    // `date_object_period_get_iterator`: no by-reference iteration
                    if native
                        && by_ref
                        && crate::builtins::datetime::uses_native_period_iterator(&o)
                    {
                        self.throw_error(
                            "Error",
                            "An iterator cannot be used with foreach by reference",
                        );
                        return;
                    }
                    // `php_dom_get_iterator`: DOM list classes hand the engine
                    // their own iterator, so foreach never creates the visible
                    // InternalIterator `getIterator()` would.
                    #[cfg(feature = "ext-libxml")]
                    if native
                        && crate::builtins::dom::nodelist::is_list(&o)
                        && !crate::builtins::dom::nodelist::is_token_list(&o)
                    {
                        if by_ref {
                            self.plain_error(
                                "An iterator cannot be used with foreach by reference",
                            );
                            return;
                        }
                        let h = IterHandle::take();
                        let Some(first) = crate::builtins::dom::nodelist::iter_first_item(self, &o)
                        else {
                            self.frames[fi].ip = op.jmp;
                            return;
                        };
                        self.set_iter(
                            fi,
                            slot,
                            #[cfg(feature = "ext-libxml")]
                            FeIter::DomList {
                                list: o,
                                index: 0,
                                current: Some(first),
                                first: true,
                                h,
                            },
                        );
                        return;
                    }
                    if native && crate::builtins::spl_iterators::fe_precheck(self, &o, by_ref) {
                        return;
                    }
                    let Some(it) = self.get_iterator(&o) else {
                        return;
                    };
                    // An aggregate may return an iterator of a different class.
                    let native = it.ce().has_internal_handlers;
                    // generator_get_iterator: a generator must declare
                    // by-reference yields to be iterated by reference
                    if native && Self::is_generator(&it) {
                        if by_ref && !Self::gen_yields_by_ref(&it) {
                            self.throw_error(
                                "Exception",
                                "You can only iterate a generator by-reference if it declared that it yields by-reference",
                            );
                            return;
                        }
                        if Self::gen_state(&it) == GenState::Finished {
                            self.throw_error(
                                "Exception",
                                "Cannot traverse an already closed generator",
                            );
                            return;
                        }
                        // generator_get_iterator allocates before rewind
                        // can resume the generator and create its first value.
                        let h = IterHandle::take();
                        if Self::gen_state(&it) != GenState::Created
                            && Self::gen_mark_advanced_peek(&it)
                        {
                            self.throw_error(
                                "Exception",
                                "Cannot rewind a generator that was already run",
                            );
                            return;
                        }
                        self.gen_ensure_initialized(&it);
                        if Self::gen_state(&it) == GenState::Finished {
                            self.frames[fi].ip = op.jmp;
                            return;
                        }
                        self.set_iter(
                            fi,
                            slot,
                            FeIter::Gen {
                                obj: it,
                                first: true,
                                h,
                            },
                        );
                        return;
                    }
                    if native && crate::builtins::classes::native_iter_spl_array(&it) {
                        // spl_array_get_iterator: the object's own cursor is
                        // the iteration state (shared with current()/next())
                        crate::builtins::spl_array::it_rewind(&it);
                        if crate::builtins::spl_array::it_current_vm(self, &it).is_none() {
                            self.frames[fi].ip = op.jmp;
                            return;
                        }
                        let h = IterHandle::take();
                        self.set_iter_with(fi, slot, || FeIter::SplArr {
                            obj: it,
                            by_ref,
                            first: true,
                            h,
                        });
                        return;
                    }
                    // Only native SPL arrays and reference-yielding generators
                    // accept by-reference iteration. Reject before rewind().
                    if by_ref
                        && ((native && crate::builtins::spl_dllist::is_dll(&it))
                            || it.ce().is_subclass_of_name(b"iterator"))
                    {
                        self.plain_error("An iterator cannot be used with foreach by reference");
                        return;
                    }
                    if native && crate::builtins::spl_dllist::native_iter(it.ce()) {
                        // spl_dllist_it_helper_rewind: its own cursor, not the
                        // object's
                        let Some((cur, pos, flags)) = crate::builtins::spl_dllist::iter_start(&it)
                        else {
                            return;
                        };
                        if cur.is_none() {
                            self.frames[fi].ip = op.jmp;
                            return;
                        }
                        self.set_iter(
                            fi,
                            slot,
                            FeIter::Dll {
                                obj: it,
                                cur,
                                pos,
                                flags,
                                first: true,
                                h: IterHandle::take(),
                            },
                        );
                        return;
                    }
                    // `iterator_init` runs inside get_iterator(), i.e.
                    // before rewind(): the wrapper's store slot is taken first,
                    // then whatever rewind() allocates. SimpleXML's rewind()
                    // builds the first view, and var_dump prints handles, so
                    // the order is observable.
                    let h = (!native || !crate::builtins::datetime::is_native_period_iterator(&it))
                        .then(IterHandle::take);
                    call_iterator_method(self, &it, b"rewind");
                    if self.exception.is_some() {
                        return;
                    }
                    self.set_iter(
                        fi,
                        slot,
                        FeIter::Iter {
                            obj: it,
                            first: true,
                            h,
                        },
                    );
                    return;
                }
                // plain object: visible properties
                // (vm_def.h FE_RESET_R: a lazy object initializes first)
                let src = o.clone();
                let o = if crate::builtins::lazy::must_init(&o) {
                    match crate::builtins::lazy::init_lazy(self, &o) {
                        Some(inst) => inst,
                        None => return,
                    }
                } else {
                    o
                };
                let hooked = crate::builtins::classes::hooked_props(&o);
                let handle = hooked.then(IterHandle::take);
                // FE_RESET_RW tracks the source variable for ordinary property
                // tables. hooked_object_get_iterator binds to the object.
                let tracked = if by_ref && !hooked {
                    match (r, op.op1) {
                        (Some(r), _) => Some(r),
                        (None, Operand::Cv(i)) => {
                            let r = ZRef::new(Zval::Obj(src.clone()));
                            self.frames[fi].slots[i as usize] = Zval::Ref(r.clone());
                            Some(r)
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                let scope = self.scope_of(fi);
                // `hooked_object_get_iterator`: a class with hooked
                // properties iterates `zho_build_properties_ex(true, ...)`,
                // whose keys are the *declared table's* mangled names
                let keys = if hooked {
                    self.hooked_iter_prop_names(&o, scope.as_ref())
                } else {
                    self.visible_prop_names(&o, scope.as_ref())
                };
                #[cfg(all(unix, feature = "ext-ev"))]
                let ev_walk = self.start_ev_property_walk(&o, hooked);
                let empty = keys.is_empty();
                #[cfg(all(unix, feature = "ext-ev"))]
                let empty = empty && ev_walk.is_none();
                if empty {
                    self.frames[fi].ip = op.jmp;
                    return;
                }
                self.set_iter(
                    fi,
                    slot,
                    FeIter::Props {
                        obj: o,
                        keys,
                        pos: 0,
                        by_ref,
                        checked: false,
                        tracked,
                        src: src.downgrade(),
                        handle,
                        #[cfg(all(unix, feature = "ext-ev"))]
                        ev_walk,
                    },
                );
            }
            other => {
                let t = match &other {
                    Zval::Undef | Zval::Null => "null".to_string(),
                    v => v.value_name(),
                };
                self.warn(format!(
                    "foreach() argument must be of type array|object, {t} given"
                ));
                self.frames[fi].ip = op.jmp;
            }
        }
    }

    #[cfg(all(unix, feature = "ext-ev"))]
    fn start_ev_property_walk(&mut self, object: &ZObj, hooked: bool) -> Option<EvForeachCursor> {
        let native = crate::builtins::ev::iteration_properties(self, object, false)?;
        let slots = crate::builtins::ev::observe_property_walk(object)?;
        if hooked {
            let properties = self.object_std_props_with(object, false, Some(&native));
            slots
                .borrow_mut()
                .start_hooked(object, &native, &properties);
        }
        Some(EvForeachCursor(slots))
    }

    /// Names of the properties visible from `scope`, in property-table order.
    /// Each entry is (table key, iteration key).
    pub(crate) fn visible_prop_names(
        &mut self,
        o: &ZObj,
        scope: Option<&Rc<crate::class::ClassEntry>>,
    ) -> Vec<PropKey> {
        let ce = o.ce().clone();
        // A hooked object's declared table always holds property-info
        // pointers, so FE_FETCH's access check runs on each key. A plain
        // object may have a materialized table, where every entry is plain.
        let all_visible = !crate::builtins::classes::hooked_props(o) && o.props_materialized();
        let mut out: Vec<(Key, PropKey)> = Vec::new();
        // A frozen table copy made during a lazy initializer is what the
        // iteration sees: it shadows the declared slots, whose live values
        // may have changed since (and gains no entry for a later init).
        let frozen = o.flags() & crate::object::oflags::PROPS_FROZEN != 0;
        #[cfg(all(unix, feature = "ext-ev"))]
        let preserve_native = crate::builtins::ev::has_live_properties(o);
        let props = o.props.borrow();
        for info in ce.slots.iter().filter(|_| !frozen) {
            let defined = !props[info.slot as usize].is_undef();
            #[cfg(all(unix, feature = "ext-ev"))]
            let defined = defined
                || preserve_native
                    && info.flags & crate::func::acc::PUBLIC != 0
                    && crate::builtins::ev::has_native_property(o, info.name.as_bytes());
            if !defined {
                continue;
            }
            let mangled = crate::vm::objects::mangle_prop_name(info);
            let entry = |key: ZStr, display: ZStr| PropKey {
                key,
                display,
                info: Some(info.clone()),
            };
            if all_visible {
                // the mangled key is the lookup key: a private name from
                // another class still resolves (see the Props fetch)
                out.push((Key::Str(mangled.clone()), entry(mangled.clone(), mangled)));
            } else if self.prop_name_accessible(&ce, &mangled, scope) {
                out.push((Key::Str(mangled.clone()), entry(mangled, info.name.clone())));
            }
            // a shadowed private property contributes one entry per name
        }
        drop(props);
        if let Some(d) = o.dyn_props.borrow().as_ref() {
            for (k, _) in d.iter() {
                let s = match &*k {
                    Key::Str(s) => s.clone(),
                    Key::Int(i) => ZStr::from(i.to_string()),
                };
                out.push((
                    k.clone(),
                    PropKey {
                        key: s.clone(),
                        display: s,
                        info: None,
                    },
                ));
            }
        }
        o.order_props(&mut out);
        out.into_iter().map(|(_, n)| n).collect()
    }

    pub(crate) fn prop_visible(
        &self,
        info: &crate::class::PropInfo,
        ce: &Rc<crate::class::ClassEntry>,
        scope: Option<&Rc<crate::class::ClassEntry>>,
    ) -> bool {
        use crate::func::acc;
        if info.flags & acc::PUBLIC != 0 {
            return true;
        }
        if info.flags & acc::PRIVATE != 0 {
            return scope.map(|s| s.id) == Some(info.ce);
        }
        let decl = crate::class::class_by_id(info.ce);
        let _ = ce;
        super::objects::check_protected(&decl, scope)
    }

    /// `REF_ADD_TYPE_SOURCE` for a typed declared property: FE_FETCH_RW
    /// binds the slot to a reference, so later writes go through the
    /// property's type check.
    fn add_type_source(r: &ZRef, info: &crate::class::PropInfoRef) {
        if info.ty.is_some()
            && !r
                .0
                .sources
                .borrow()
                .iter()
                .any(|s| PropInfoRef::ptr_eq(s, info))
        {
            r.0.sources.borrow_mut().push(info.clone());
        }
    }

    pub(crate) fn op_fe_fetch(&mut self, fi: usize, op: &Op) {
        let _ = self.op_fe_fetch_fast(fi, op);
    }

    /// Returns `true` when `FeFetchR` completed without
    /// running any destructor or error path (so callers can skip slow-event checks).
    #[inline]
    pub(crate) fn op_fe_fetch_fast(&mut self, fi: usize, op: &Op) -> bool {
        let Operand::Tmp(slot) = op.op1 else {
            return false;
        };
        let pos = {
            let iters = self.frames[fi].iters();
            if iters.last().is_some_and(|(s, _)| *s == slot) {
                iters.len() - 1
            } else if let Some(p) = iters.iter().rposition(|(s, _)| *s == slot) {
                p
            } else {
                self.frames[fi].ip = op.jmp;
                return true;
            }
        };
        if op.code == Opcode::FeFetchR {
            let want_key = !op.result.is_unused();
            if let Some(cold) = self.frames[fi].cold.as_deref_mut()
                && let FeIter::Arr { arr, pos: idx } = &mut cold.iters[pos].1
            {
                let Some((next, key, value)) = arr.next_valid_entry(*idx, want_key) else {
                    self.frames[fi].ip = op.jmp;
                    return true;
                };
                *idx = next;
                return self.store_foreach_value(fi, op, key, value);
            }
            if let Some(cold) = self.frames[fi].cold.as_deref_mut()
                && let FeIter::SplArr {
                    obj,
                    by_ref: false,
                    first,
                    ..
                } = &mut cold.iters[pos].1
                && let Some(entry) =
                    crate::builtins::spl_array::try_fetch_array(obj, first, want_key)
            {
                let Some((key, value)) = entry else {
                    self.frames[fi].ip = op.jmp;
                    return true;
                };
                return self.store_foreach_value(fi, op, key, value);
            }
            if let FeIter::Gen {
                obj, first: false, ..
            } = &self.frames[fi].iters()[pos].1
                && let Some((key, value)) = self.gen_fetch_parked(obj, want_key)
            {
                return self.store_foreach_value(fi, op, key, value);
            }
        }
        let mut it = std::mem::replace(
            &mut self.frames[fi].cold_mut().iters[pos].1,
            FeIter::Fetching,
        );
        // FE_FETCH_RW re-reads the array/object held by FE_RESET_RW's result.
        // A body that replaced it with a scalar must warn once and end the loop;
        // FE_FETCH_R never performs this check (vm_def.h:7429).
        if op.code == Opcode::FeFetchRw {
            let (target, checked) = match &mut it {
                FeIter::ArrRef { r, by_ref, .. } if *by_ref => (Some(r.get()), None),
                FeIter::Props {
                    tracked, checked, ..
                } => (tracked.as_ref().map(|r| r.get()), Some(checked)),
                _ => (None, None),
            };
            if let Some(t) = target
                && !matches!(t, Zval::Arr(_) | Zval::Obj(_))
            {
                if checked.as_ref().is_none_or(|c| !**c) {
                    self.warn(format!(
                        "foreach() argument must be of type array|object, {} given",
                        t.value_name()
                    ));
                    if let Some(c) = checked {
                        *c = true;
                    }
                }
                let iters = &mut self.frames[fi].cold_mut().iters;
                match iters.iter().position(|(s, _)| *s == slot) {
                    Some(p) => iters[p].1 = it,
                    None => iters.push((slot, it)),
                }
                self.frames[fi].ip = op.jmp;
                return false;
            }
        }
        let item = self.fe_next(fi, &mut it, op.result.is_unused());
        // the iterator may have been freed by user code (rare): reinsert by slot
        let iters = &mut self.frames[fi].cold_mut().iters;
        match iters.iter().position(|(s, _)| *s == slot) {
            Some(p) => iters[p].1 = it,
            None => iters.push((slot, it)),
        }
        let Some((k, v)) = item else {
            if self.exception.is_none() {
                self.frames[fi].ip = op.jmp;
            }
            return false;
        };
        if op.code == Opcode::FeFetchR {
            self.store_foreach_value(fi, op, k, v);
        } else {
            self.set(fi, op.op2, v);
            self.set(fi, op.result, k);
        }
        false
    }

    /// FE_FETCH_R assigns a dereferenced value. A plain destination can
    /// take ownership directly. A reference may require a type check and
    /// must go through ordinary assignment before the key is stored.
    #[inline]
    fn store_foreach_value(&mut self, fi: usize, op: &Op, key: Zval, value: Zval) -> bool {
        fn replace(slot: &mut Zval, value: Zval) -> bool {
            let old = std::mem::replace(slot, value);
            matches!(
                old,
                Zval::Undef
                    | Zval::Null
                    | Zval::Bool(_)
                    | Zval::Long(_)
                    | Zval::Double(_)
                    | Zval::Str(_)
            )
        }
        let mut pure = match op.op2 {
            Operand::Cv(i) if matches!(self.frames[fi].slots[i as usize], Zval::Ref(_)) => {
                let slot = super::location::Slot::frame(self, fi, i as usize);
                self.assign_to_slot(slot, value);
                false
            }
            Operand::Cv(i) => replace(&mut self.frames[fi].slots[i as usize], value.unref()),
            Operand::Tmp(i) => replace(&mut self.frames[fi].slots[i as usize], value),
            _ => false,
        };
        if let Operand::Tmp(i) = op.result {
            pure &= replace(&mut self.frames[fi].slots[i as usize], key);
        }
        pure
    }

    /// Advance an iterator: Some((key, value)) or None at the end.
    fn fe_next(&mut self, fi: usize, it: &mut FeIter, _no_key: bool) -> Option<(Zval, Zval)> {
        match it {
            FeIter::Fetching => None,
            #[cfg(not(target_os = "wasi"))]
            FeIter::CData {
                obj,
                current,
                pos,
                len,
                by_ref,
                ..
            } => {
                if *pos >= *len {
                    return None;
                }
                *current = None;
                let key = *pos as i64;
                let value = crate::builtins::ffi::iteration_value(self, obj, key, *by_ref)?;
                *current = Some(value.clone());
                *pos += 1;
                Some((Zval::Long(key), value))
            }
            FeIter::Arr { arr, pos } => {
                let p = arr.valid_pos(*pos);
                let (k, v) = arr.entry_at(p)?;
                let r = (k.to_zval(), v.deref());
                *pos = p + 1;
                Some(r)
            }
            FeIter::ArrRef {
                r,
                by_ref: _,
                pos,
                generation,
                foreach_epoch,
                foreach_offset,
                last_key,
                reset_seen,
                shrink_seen,
                splice_seen,
                bound,
            } => {
                let mut inner = r.borrow_mut();
                let Zval::Arr(a) = &mut *inner else {
                    return None;
                };
                let rebound = ArrayHandle::as_ptr(a) as usize != *bound;
                let a = ArrayHandle::make_mut(a);
                // `array_dup_ht_iterators` carries the cursor over to a
                // copy of the table it is iterating; only a different table
                // re-seeds. A copy made by the `make_mut` here is the same
                // iteration, so `bound` just follows it.
                let copied = rebound && a.copy_src() == Some(*bound);
                *bound = a as *const _ as usize;
                // `hash_iterator_pos_ex` re-binds to a different table,
                // seeding from its internal pointer (GH-19613: assigning the
                // iterated array into itself separates it every fetch)
                if rebound && !copied {
                    *pos = a.ip();
                    *generation = a.generation();
                    *foreach_epoch = a.foreach_epoch();
                    *foreach_offset = a.foreach_offset();
                    *last_key = None;
                    *reset_seen = a.iter_id();
                    *shrink_seen = a.shrink_gen();
                    *splice_seen = a.splice_gen();
                } else if !rebound && a.iter_id() != *reset_seen {
                    // the same table was replaced (array_splice): re-seed and
                    // skip the relocation below, which would move the cursor
                    // past the re-seeded element using the pre-splice `last_key`
                    *reset_seen = a.iter_id();
                    // php_splice set nInternalPointer = 0 and FE_FETCH advances
                    // from there; ip() skips empties, which the entry_at below
                    // would do anyway
                    *pos = a.ip();
                    *generation = a.generation();
                    *foreach_epoch = a.foreach_epoch();
                    *foreach_offset = a.foreach_offset();
                    *last_key = None;
                    *shrink_seen = a.shrink_gen();
                    *splice_seen = a.splice_gen();
                } else if a.splice_gen() != *splice_seen {
                    let mapped = a.splice_position(*pos);
                    if let Some(p) = mapped {
                        *pos = p as usize;
                    }
                    *splice_seen = a.splice_gen();
                    *generation = a.generation();
                    *foreach_epoch = a.foreach_epoch();
                    *foreach_offset = a.foreach_offset();
                    *shrink_seen = a.shrink_gen();
                    *last_key = None;
                } else if a.shrink_gen() != *shrink_seen {
                    // trailing delete clamped nNumUsed before the body
                    // appended; snap a cursor that was one past the old end
                    if *pos > a.shrink_to() as usize {
                        *pos = a.shrink_to() as usize;
                    }
                    *shrink_seen = a.shrink_gen();
                }
                if a.iter_id() == *reset_seen && a.generation() != *generation {
                    if a.foreach_epoch() != *foreach_epoch {
                        *pos =
                            ((*pos as i64 + a.foreach_offset() - *foreach_offset).max(0)) as usize;
                        *foreach_epoch = a.foreach_epoch();
                        *foreach_offset = a.foreach_offset();
                    } else if let Some(k) = last_key.clone() {
                        // positions moved: relocate after the last visited key,
                        // as `hash_iterators_update` does for the buckets
                        // a sort rewrote (array.c:3250, hash.c:1612)
                        if let Some(p) = a.find_pos(&k) {
                            *pos = p + 1;
                        }
                    }
                    *generation = a.generation();
                }
                let p = a.valid_pos(*pos);
                let k = a.query_entry_at(p, |key, _| key.clone())?;
                let er = a.update_at(p, super::make_ref);
                *pos = p + 1;
                *last_key = Some(k.clone());
                Some((k.to_zval(), Zval::Ref(er)))
            }
            FeIter::Props {
                obj,
                keys,
                pos,
                by_ref,
                checked: _,
                tracked,
                src,
                handle,
                #[cfg(all(unix, feature = "ext-ev"))]
                ev_walk,
            } => {
                // FE_FETCH_RW reads the CV's reference again: a body
                // assignment to it switches the iterated object (and
                // initializes it if lazy)
                if let Some(r) = tracked {
                    let cur = match r.get() {
                        Zval::Obj(cur) => cur,
                        // shortcut: a body that replaces the object with an
                        // array/non-object ends the loop here
                        _ => return None,
                    };
                    let same = src
                        .upgrade()
                        .is_some_and(|old| ZObj::ptr_eq(&ZObj::from_rc(old), &cur));
                    if !same {
                        *src = cur.downgrade();
                        let cur = if crate::builtins::lazy::must_init(&cur) {
                            crate::builtins::lazy::init_lazy(self, &cur)?
                        } else {
                            cur
                        };
                        *obj = cur;
                        let scope = self.scope_of(fi);
                        *keys = self.visible_prop_names(obj, scope.as_ref());
                        #[cfg(all(unix, feature = "ext-ev"))]
                        {
                            *ev_walk = self.start_ev_property_walk(obj, false);
                        }
                        *pos = 0;
                    }
                }
                let scope = self.scope_of(fi);
                let hooked = handle.is_some();
                // PHP retrieves the native table again on every fetch,
                // including the final fetch at the end of the loop.
                #[cfg(all(unix, feature = "ext-ev"))]
                let native = if hooked {
                    None
                } else {
                    crate::builtins::ev::iteration_properties(self, obj, *by_ref)
                };
                #[cfg(all(unix, feature = "ext-ev"))]
                let ev_table = ev_walk.as_ref().and_then(|walk| {
                    let overlay = if hooked {
                        crate::builtins::ev::cached_properties(obj)
                    } else {
                        native.clone()
                    }?;
                    Some((walk, self.object_std_props_with(obj, false, Some(&overlay))))
                });
                loop {
                    #[cfg(all(unix, feature = "ext-ev"))]
                    let ev_entry = if let Some((walk, table)) = &ev_table
                        && (!hooked || *pos >= keys.len())
                    {
                        let key = if hooked {
                            walk.0.borrow_mut().next_hooked_slot(table)?
                        } else {
                            let (key, position) = walk.0.borrow_mut().next_slot(table, *pos)?;
                            *pos = position + 1;
                            key
                        };
                        let name = match &key {
                            Key::Str(name) => name.clone(),
                            Key::Int(index) => ZStr::from(index.to_string()),
                        };
                        if matches!(&key, Key::Str(_))
                            && !self.prop_name_accessible(obj.ce(), &name, scope.as_ref())
                        {
                            continue;
                        }
                        let info = if hooked {
                            None
                        } else {
                            obj.ce()
                                .slots
                                .iter()
                                .find(|info| super::objects::mangle_prop_name(info) == name)
                                .cloned()
                        };
                        let display = info
                            .as_ref()
                            .map_or_else(|| name.clone(), |info| info.name.clone());
                        Some((
                            PropKey {
                                key: name,
                                display,
                                info,
                            },
                            key,
                        ))
                    } else {
                        None
                    };
                    #[cfg(not(all(unix, feature = "ext-ev")))]
                    let ev_entry: Option<(PropKey, Key)> = None;
                    let (property, physical_key) = if let Some((property, key)) = ev_entry {
                        (property, Some(key))
                    } else {
                        if *pos >= keys.len() {
                            // PHP iterates the live property table: properties
                            // added by the body are visited after the ones present
                            // at FE_RESET
                            let lives = if hooked {
                                self.hooked_iter_dynamic_names(obj)
                            } else {
                                self.visible_prop_names(obj, scope.as_ref())
                            };
                            let before = keys.len();
                            for pair in lives {
                                if !keys.iter().any(|k| k.key == pair.key) {
                                    keys.push(pair);
                                }
                            }
                            if keys.len() == before {
                                return None;
                            }
                        }
                        let property = keys.get(*pos)?.clone();
                        *pos += 1;
                        (property, None)
                    };
                    let PropKey {
                        key: name,
                        display,
                        info: entry,
                    } = property;
                    #[cfg(all(unix, feature = "ext-ev"))]
                    {
                        if let Some(value) = native.as_ref().and_then(|table| {
                            table.query_str(name.as_bytes(), |value| {
                                if *by_ref {
                                    value.clone()
                                } else {
                                    value.deref()
                                }
                            })
                        }) {
                            return Some((Zval::Str(display), value));
                        }
                        if hooked && entry.is_none() {
                            let key = Key::Str(name.clone());
                            let indirect_slot = obj.ce().slots.iter().find(|info| {
                                !info.is_virtual()
                                    && super::objects::mangle_prop_name(info) == name
                                    && !obj.frozen_prop(&key)
                            });
                            if let Some(value) = crate::builtins::ev::cached_iteration_value(
                                obj,
                                &name,
                                *by_ref,
                                indirect_slot.map(|info| info.slot),
                            ) {
                                return Some((Zval::Str(display), value));
                            }
                        }
                        if hooked
                            && name.as_bytes() == b"data"
                            && entry.as_ref().is_some_and(|info| !info.has_hooks())
                            && let Some(value) = crate::builtins::ev::declared_data(obj, *by_ref)
                        {
                            if value.is_undef() {
                                continue;
                            }
                            return Some((Zval::Str(display), value));
                        }
                    }
                    // the frozen table copy is the value, not the live slot
                    if obj.frozen_prop(&Key::Str(name.clone())) {
                        let mut d = obj.dyn_props.borrow_mut();
                        let Some(d) = d.as_mut() else { continue };
                        let value = d.update(&Key::Str(name.clone()), |slot| {
                            if *by_ref {
                                Zval::Ref(super::make_ref(slot))
                            } else {
                                slot.deref()
                            }
                        });
                        let Some(value) = value else { continue };
                        return Some((Zval::Str(display), value));
                    }
                    // `zho_declared_it_fetch_current`: a hooked property with
                    // no get hook is skipped; by-reference iteration needs a
                    // `&get` hook, and the value comes from read_property
                    if hooked {
                        let ce = obj.ce().clone();
                        // the declared table names the property info directly
                        let slot = entry.as_ref().cloned().or_else(|| {
                            ce.slots
                                .iter()
                                .find(|i| {
                                    crate::vm::objects::mangle_prop_name(i).as_bytes()
                                        == name.as_bytes()
                                })
                                .cloned()
                        });
                        if let Some(info) = slot.filter(|i| i.has_hooks()) {
                            let info = info.clone();
                            // `zho_declared_it_fetch_current`: only a virtual
                            // property without a get hook is unreachable; a
                            // backed one reads its slot through read_property
                            if info.hooks[0].is_none() {
                                if info.is_virtual() {
                                    continue;
                                }
                                // read_property returns `uninitialized_zval`
                                // for an uninitialized backing slot
                                if obj.props.borrow()[info.slot as usize].is_undef() {
                                    continue;
                                }
                            }
                            if *by_ref
                                && !info.hooks[0].as_ref().is_some_and(|g| {
                                    g.flags & crate::func::acc::RETURN_REFERENCE != 0
                                })
                            {
                                self.throw_error(
                                    "Error",
                                    format!(
                                        "Cannot create reference to property {}::${}",
                                        obj.class_name().c_str(),
                                        display.to_string_lossy()
                                    ),
                                );
                                return None;
                            }
                            let n = info.name.clone();
                            let o = obj.clone();
                            let v = self.read_hooked_property_for_iter(&o, &info, &n, *by_ref);
                            if self.exception.is_some() {
                                return None;
                            }
                            let Some(v) = v else { continue };
                            return Some((Zval::Str(display), v));
                        }
                    }
                    // skip properties removed since the iteration started
                    let o = obj.clone();
                    let ce = o.ce().clone();
                    // a mangled key names the table entry directly (the
                    // materialized-table branch of FE_FETCH reads it as-is)
                    if name.first() == Some(&0) {
                        let (_, plain) = crate::vm::objects::unmangle(name.as_bytes());
                        let key = Zval::Str(ZStr::from_slice(plain));
                        let slot = ce.slots.iter().position(|p| {
                            crate::vm::objects::mangle_prop_name(p).as_bytes() == name.as_bytes()
                        });
                        let Some(i) = slot else {
                            // an undeclared (dynamic) property whose name looks
                            // mangled stays under its raw key and iterates
                            // under the unmangled name
                            let mut d = o.dyn_props.borrow_mut();
                            let Some(d) = d.as_mut() else { continue };
                            let raw = Key::Str(ZStr::from_slice(name.as_bytes()));
                            let value = d.update(&raw, |slot| {
                                if *by_ref {
                                    Zval::Ref(super::make_ref(slot))
                                } else {
                                    slot.deref()
                                }
                            });
                            let Some(value) = value else { continue };
                            return Some((key, value));
                        };
                        let mut props = o.props.borrow_mut();
                        if props[i].is_undef() {
                            continue;
                        }
                        let info = &ce.slots[i];
                        if *by_ref && info.is_readonly() {
                            let decl = crate::class::class_by_id(info.ce);
                            self.plain_error(format!(
                                "Cannot acquire reference to readonly property {}::${}",
                                decl.name.c_str(),
                                String::from_utf8_lossy(plain)
                            ));
                            return None;
                        }
                        if *by_ref {
                            let r = super::make_ref(&mut props[i]);
                            Self::add_type_source(&r, info);
                            return Some((key, Zval::Ref(r)));
                        }
                        return Some((key, props[i].deref()));
                    }
                    let key = Zval::Str(name.clone());
                    // An ordinary property-table iterator accesses backing
                    // slots directly after reassignment to a hooked object.
                    let lookup = match entry.filter(|info| !hooked && info.has_hooks()) {
                        Some(info) => super::objects::PropLookup::Slot(info.slot as usize, info),
                        None => self.prop_lookup_inner(&ce, &name, scope.as_ref(), true),
                    };
                    match lookup {
                        super::objects::PropLookup::Slot(i, info) => {
                            // an unmangled key is a dynamic-table entry or a
                            // public slot: `check_property_access(...,
                            // is_dynamic=1)` only accepts a public property,
                            // so a private ancestor property is skipped
                            if info.flags & crate::func::acc::PUBLIC == 0 {
                                continue;
                            }
                            let mut props = o.props.borrow_mut();
                            if props[i].is_undef() {
                                continue;
                            }
                            if *by_ref && info.is_readonly() {
                                let decl = crate::class::class_by_id(info.ce);
                                self.plain_error(format!(
                                    "Cannot acquire reference to readonly property {}::${}",
                                    decl.name.c_str(),
                                    name.to_string_lossy()
                                ));
                                return None;
                            }
                            if *by_ref {
                                let r = super::make_ref(&mut props[i]);
                                Self::add_type_source(&r, &info);
                                return Some((key, Zval::Ref(r)));
                            }
                            return Some((key, props[i].deref()));
                        }
                        _ => {
                            let mut d = o.dyn_props.borrow_mut();
                            let Some(d) = d.as_mut() else { continue };
                            let k = Key::from_zstr(&name);
                            let k2 = Key::Str(name.clone());
                            let lookup = physical_key
                                .as_ref()
                                .unwrap_or_else(|| if d.contains_key(&k2) { &k2 } else { &k });
                            let value = d.update(lookup, |slot| {
                                if *by_ref {
                                    Zval::Ref(super::make_ref(slot))
                                } else {
                                    slot.deref()
                                }
                            });
                            let Some(value) = value else { continue };
                            let key = physical_key.unwrap_or(k).to_zval();
                            return Some((key, value));
                        }
                    }
                }
            }
            FeIter::Dll {
                obj,
                cur,
                pos,
                flags,
                first,
                h: _,
            } => {
                // the iterator was rewound by FE_RESET; step after yielding
                if !*first {
                    crate::builtins::spl_dllist::advance(obj, cur, pos, *flags);
                }
                *first = false;
                let id = (*cur)?;
                let v = crate::builtins::spl_dllist::value_of(obj, id)?;
                Some((Zval::Long(*pos), v))
            }
            FeIter::SplArr {
                obj,
                by_ref,
                first,
                h: _,
            } => {
                // the cursor was rewound by FE_RESET; `move_forward` runs at
                // the start of every later fetch, so the body still sees the
                // element it was handed through current()/key()
                if !*first {
                    crate::builtins::spl_array::it_next(self, obj);
                }
                *first = false;
                let (obj, by_ref) = (obj.clone(), *by_ref);
                let (k, v) = if by_ref {
                    crate::builtins::spl_array::it_current_ref_vm(self, &obj)?
                } else {
                    crate::builtins::spl_array::it_current_vm(self, &obj)?
                };
                Some((k.to_zval(), v))
            }
            FeIter::Fixed {
                obj,
                pos,
                first,
                h: _,
            } => {
                // spl_fixedarray_it: the cursor is the iterator's own, and
                // `valid` re-checks the live size every time
                if !*first {
                    *pos += 1;
                }
                *first = false;
                crate::builtins::spl_fixed::iter_at(obj, *pos)
            }
            FeIter::Pdo {
                obj,
                ahead,
                pos,
                first,
                h: _,
            } => {
                if !*first {
                    drop(ahead.take());
                    *ahead = crate::builtins::pdo::iter_fetch(self, obj);
                    *pos += 1;
                }
                *first = false;
                ahead.clone().map(|v| (Zval::Long(*pos), v))
            }
            #[cfg(feature = "ext-libxml")]
            FeIter::DomList {
                list,
                index,
                current,
                first,
                h: _,
            } => {
                if !*first {
                    // `php_dom_iterator_move_forward`: build the next wrapper
                    // while the previous one is still held, then release it.
                    let prev = current.take();
                    *index += 1;
                    *current = crate::builtins::dom::nodelist::iter_advance(
                        self,
                        list,
                        *index,
                        prev.as_ref(),
                    );
                    drop(prev);
                }
                *first = false;
                current.clone().map(|v| {
                    (
                        crate::builtins::dom::nodelist::current_key(list, *index, current.as_ref()),
                        v,
                    )
                })
            }
            #[cfg(feature = "ext-parallel")]
            FeIter::ParallelEvents {
                obj,
                current,
                position,
                first,
                h: _,
            } => {
                if !*first {
                    *position += 1;
                    let event = crate::builtins::parallel::events::poll(self, obj);
                    *current = matches!(event, Zval::Obj(_)).then_some(event);
                }
                *first = false;
                current.clone().map(|event| (Zval::Long(*position), event))
            }
            FeIter::Iter { obj, first, h: _ } => {
                // a RecursiveIteratorIterator subclass with a C-level iterator
                // runs these without a call frame (user_it_* vs
                // spl_recursive_it_*); DatePeriod's iterator is frame-free too
                let call = |vm: &mut Vm, name: &[u8]| call_iterator_method(vm, obj, name);
                if !*first {
                    call(self, b"next");
                    if self.exception.is_some() {
                        return None;
                    }
                }
                *first = false;
                let valid = call(self, b"valid");
                if self.exception.is_some() || !valid.is_some_and(|v| super::ops::truthy(&v)) {
                    return None;
                }
                let v = call(self, b"current")?;
                let k = if _no_key {
                    Zval::Null
                } else {
                    call(self, b"key")?
                };
                Some((k, v))
            }
            FeIter::WeakMap {
                obj,
                pos,
                by_ref,
                h: _,
            } => crate::builtins::classobj::iter_fetch(obj, pos, *by_ref),
            FeIter::Gen { obj, first, h: _ } => {
                let o = obj.clone();
                if !*first {
                    return self.gen_next_and_current(&o, !_no_key);
                }
                *first = false;
                if Self::gen_state(&o) == GenState::Finished {
                    return None;
                }
                let (v, k) = Self::gen_current_opt(&o, !_no_key);
                Some((k, v))
            }
        }
    }
}

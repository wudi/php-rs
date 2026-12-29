//! Object casts and property enumeration for foreach and other consumers.

use std::rc::Rc;

use super::{HookedProps, mangle_prop_name, unmangle};
use crate::array::{DeclaredKeyLayout, Key, ZArray};
use crate::class::{ClassEntry, DeclaredCastKeys, PropInfoRef};
use crate::func::acc;
use crate::object::ZObj;
use crate::vm::Vm;
use crate::vm::iter::PropKey;
use crate::zval::{ZRef, ZStr, Zval};

impl Vm<'_> {
    /// `zlo_is_iterating`: an in-progress foreach holds the object.
    pub(crate) fn obj_is_iterating(&self, o: &ZObj) -> bool {
        let is_it = |it: &crate::vm::iter::FeIter| match it {
            crate::vm::iter::FeIter::Props { obj, .. } => ZObj::ptr_eq(obj, o),
            _ => false,
        };
        if self
            .frames
            .iter()
            .any(|f| f.iters().iter().any(|(_, i)| is_it(i)))
        {
            return true;
        }
        // an initialized proxy also covers its real instance
        if o.flags() & crate::object::oflags::LAZY_PROXY != 0
            && crate::builtins::lazy::initialized(o)
        {
            let inst = crate::builtins::lazy::get_instance(o);
            return self.obj_is_iterating(&inst);
        }
        false
    }

    /// The hooked-object iterator's value for one property: read_property's
    /// result, or its reference when iterating by reference.
    pub(crate) fn read_hooked_property_for_iter(
        &mut self,
        o: &ZObj,
        info: &PropInfoRef,
        name: &ZStr,
        by_ref: bool,
    ) -> Option<Zval> {
        let v = self.read_hooked_enumeration_value(o, info, name);
        if self.exception.is_some() {
            return None;
        }
        if v.is_undef() {
            return None;
        }
        if by_ref {
            return Some(match v {
                Zval::Ref(r) => Zval::Ref(r),
                v => Zval::Ref(ZRef::new(v)),
            });
        }
        Some(v.deref())
    }

    fn read_hooked_enumeration_value(&mut self, o: &ZObj, info: &PropInfoRef, name: &ZStr) -> Zval {
        #[cfg(all(unix, feature = "ext-ev"))]
        if name.as_bytes() == b"data"
            && let Some(value) = crate::builtins::ev::native_data(o)
        {
            return value;
        }
        #[cfg(all(unix, feature = "ext-ev"))]
        if let Some(value) = crate::builtins::ev::read_property(self, o, name) {
            return value;
        }
        self.read_hooked_property(o, info, name, true)
    }

    /// `zho_build_properties_ex(zobj, check_access=true, force_ptr=true, false)`:
    /// the hooked-object iterator's declared-property table, as its keys. The
    /// parent-first walk inserts by the *mangled* name, so a private property
    /// redeclared as public in a child contributes only the parent's key.
    pub(crate) fn hooked_iter_prop_names(
        &mut self,
        o: &ZObj,
        scope: Option<&Rc<ClassEntry>>,
    ) -> Vec<PropKey> {
        let ce = o.ce().clone();
        let mut chain: Vec<Rc<ClassEntry>> = Vec::new();
        let mut c = Some(ce.clone());
        while let Some(x) = c {
            c = x.parent.clone();
            chain.push(x);
        }
        let mut keys: Vec<PropKey> = Vec::new();
        for pce in chain.iter().rev() {
            for info in pce.props.values() {
                if info.is_static() {
                    continue;
                }
                let mut name = mangle_prop_name(info);
                if info.flags & acc::PROTECTED != 0 {
                    let plain = unmangle(name.as_bytes()).1;
                    let unmangled = ZStr::from_slice(plain);
                    let promoted = ce
                        .props
                        .get(&unmangled)
                        .is_some_and(|child| child.flags & acc::PUBLIC != 0);
                    if promoted {
                        name = unmangled;
                    }
                }
                // `check_property_access(zobj, name, false)`; the table
                // uses the *prototype's* visibility, so a private property
                // shadowed by a public one in a child is no longer reachable
                if !self.prop_name_accessible(&ce, &name, scope) {
                    continue;
                }
                // hash_update_ptr: the later (child) declaration replaces
                // the value but keeps the position the key already had
                let display = ZStr::from_slice(unmangle(name.as_bytes()).1);
                if let Some(k) = keys.iter_mut().find(|k| k.key == name) {
                    k.info = Some(info.clone());
                    continue;
                }
                keys.push(PropKey {
                    key: name,
                    display,
                    info: Some(info.clone()),
                });
            }
        }
        keys
    }

    /// Dynamic-property names the hooked iterator visits after the declared
    /// ones (`zho_dynamic_it_fetch_current`).
    pub(crate) fn hooked_iter_dynamic_names(&self, o: &ZObj) -> Vec<PropKey> {
        let mut out = Vec::new();
        if let Some(d) = o.dyn_props.borrow().as_ref() {
            for (k, v) in d.iter() {
                if v.is_undef() {
                    continue;
                }
                let s = match &*k {
                    Key::Str(s) => s.clone(),
                    Key::Int(i) => ZStr::from(i.to_string()),
                };
                out.push(PropKey {
                    key: s.clone(),
                    display: s,
                    info: None,
                });
            }
        }
        out
    }

    /// `std_cast_object_tostring`.
    pub fn object_to_string(&mut self, o: &ZObj) -> Option<ZStr> {
        if let Some(r) = crate::builtins::classes::object_cast_string(self, o) {
            return r;
        }
        match o.ce().magic.tostring.clone() {
            Some(f) => {
                let r = self.call_method_func(o.clone(), f, Vec::new())?;
                // std_cast_object_tostring unwraps a reference return
                match r.deref() {
                    Zval::Str(s) => Some(s),
                    other => {
                        if self.exception.is_none() {
                            self.plain_error(format!(
                                "{}::__toString(): Return value must be of type string, {} returned",
                                o.class_name().c_str(),
                                other.value_name()
                            ));
                        }
                        None
                    }
                }
            }
            None => {
                // std_cast_object_tostring raises this only while no
                // exception is pending: a comparator that keeps converting
                // after the first failure must not chain a second Error
                if self.exception.is_none() {
                    self.plain_error(format!(
                        "Object of class {} could not be converted to string",
                        o.class_name().c_str()
                    ));
                }
                None
            }
        }
    }

    /// Properties as an array with mangled names (`(array)` cast,
    /// `get_properties`), slots first then dynamic. The cast reads the
    /// handlers' table directly (`PROP_PURPOSE_ARRAY_CAST`), so a hooked
    /// property shows its backing slot, not the get hook's value.
    pub fn object_to_array(&mut self, o: &ZObj, for_debug: bool) -> ZArray {
        // a shadowed private property has one slot per declaring class, so the
        // cast reads the slots rather than the name-keyed hooked table
        let a = if Self::use_standard_hooked_cast(o) {
            self.object_std_props(o, for_debug)
        } else {
            self.object_raw_props(o, for_debug)
        };
        // proptable_to_symtable: a numeric-string property name becomes
        // an integer key on the way into a symtable
        let mut out = ZArray::with_capacity(a.len());
        for (k, v) in a.iter() {
            let k = match &*k {
                Key::Str(s) => Key::from_zstr(s),
                k => k.clone(),
            };
            out.set(k, v.clone());
        }
        out
    }

    /// The property table itself (`PROP_PURPOSE_VAR_EXPORT`): a dynamic
    /// property keeps its name as a string key, even a numeric one.
    pub fn object_raw_props(&mut self, o: &ZObj, for_debug: bool) -> ZArray {
        // a class with hooks builds its own table, and for VAR_EXPORT the
        // consumer reads each hooked entry through read_property
        if for_debug {
            if let Some(a) = crate::builtins::classes::object_properties_hook(self, o, true, false)
            {
                return a;
            }
            return self.object_std_props(o, true);
        }
        if crate::builtins::classes::hooked_props(o) {
            return self.hooked_object_props(o, HookedProps::VarExport);
        }
        // PROP_PURPOSE_VAR_EXPORT initializes a lazy object
        if crate::builtins::lazy::must_init(o) {
            let Some(inst) = crate::builtins::lazy::init_lazy(self, o) else {
                return ZArray::new();
            };
            if let Some(a) =
                crate::builtins::classes::object_properties_hook(self, &inst, false, false)
            {
                return a;
            }
            return self.object_std_props(&inst, false);
        }
        if let Some(a) = crate::builtins::classes::object_properties_hook(self, o, false, false) {
            return a;
        }
        self.object_std_props(o, false)
    }

    /// `convert_to_array` (operators.c:843): a Closure is not unwrapped
    /// into its property table, it becomes element 0; everything else is the
    /// `(array)` cast.
    pub fn convert_to_array(&mut self, v: &Zval) -> ZArray {
        match v.deref() {
            Zval::Arr(a) => (*a).clone(),
            Zval::Undef | Zval::Null => ZArray::new(),
            Zval::Obj(o) if o.ce().lcname.as_bytes() == b"closure" => {
                ZArray::from_list(vec![Zval::Obj(o.clone())])
            }
            Zval::Obj(o) => {
                let o = o.clone();
                self.object_to_array_no_init(&o)
            }
            other => ZArray::from_list(vec![other.clone()]),
        }
    }

    /// `get_properties_no_lazy_init` as a mangled-name array: the
    /// `(array)` cast (`PROP_PURPOSE_ARRAY_CAST`).
    /// The `(array)` cast (`PROP_PURPOSE_ARRAY_CAST`): as
    /// `get_properties_for`, it goes through the object's
    /// `get_properties` handler — SimpleXML's `sxe_get_properties` and the
    /// DOM/XMLReader views are non-std tables that only exist there.
    pub fn object_to_array_no_init(&mut self, o: &ZObj) -> ZArray {
        // PROP_PURPOSE_ARRAY_CAST reads the handlers' table, so a hooked
        // property shows its backing slot rather than the get hook's value
        let a = if Self::use_standard_hooked_cast(o) {
            self.object_slot_table(o)
        } else if let Some(hooked) =
            crate::builtins::classes::object_properties_hook(self, o, false, false)
        {
            hooked
        } else {
            // no properties hash yet: `std_build_object_properties_array`
            return self.std_array_cast(o);
        };
        let mut out = ZArray::with_capacity(a.len());
        for (k, v) in a.iter() {
            let k = match &*k {
                Key::Str(s) => Key::from_zstr(s),
                k => k.clone(),
            };
            out.set(k, v.clone());
        }
        out
    }

    fn use_standard_hooked_cast(o: &ZObj) -> bool {
        #[cfg(all(unix, feature = "ext-ev"))]
        if crate::builtins::ev::has_object_properties(o) {
            return false;
        }
        crate::builtins::classes::hooked_props(o)
    }

    /// `(array)` of a std object whose properties hash was never built.
    /// A reference held only by the property is copied as its value
    /// (`std_build_object_properties_array`).
    fn std_array_cast(&mut self, o: &ZObj) -> ZArray {
        if o.flags() & crate::object::oflags::LAZY_PROXY != 0
            && crate::builtins::lazy::initialized(o)
        {
            let inst = crate::builtins::lazy::get_instance(o);
            return self.std_array_cast(&inst);
        }
        let ce = o.ce();
        // Only a custom order needs to stage and sort the property list.
        if !o.props_materialized() {
            let props = o.props.borrow();
            if let Some(dynamic) = o.dyn_props.borrow().as_deref() {
                return DeclaredCastKeys::with_dynamic(ce, &props, dynamic);
            }
            return super::declared_properties_array(ce, &props);
        }
        let ce = ce.clone();
        // a dynamic property builds the properties hash, and that path keeps
        // the reference (`proptable_to_symtable`)
        let unwrap_sole = o.dyn_props.borrow().is_none();
        let mut entries = Vec::new();
        let props = o.props.borrow();
        for info in &ce.slots {
            let v = &props[info.slot as usize];
            if v.is_undef() {
                continue;
            }
            let v = match v {
                Zval::Ref(r) if unwrap_sole && r.refcount() == 1 => r.get(),
                v => v.clone(),
            };
            entries.push((Key::Str(mangle_prop_name(info)), v));
        }
        drop(props);
        if let Some(d) = o.dyn_props.borrow().as_ref() {
            for (k, v) in d.iter() {
                entries.push((k.clone(), v.clone()));
            }
        }
        o.order_props(&mut entries);
        let mut out = ZArray::with_capacity(entries.len());
        for (k, v) in entries {
            let k = match k {
                Key::Str(s) => Key::from_zstr(&s),
                k => k,
            };
            out.set(k, v);
        }
        out
    }

    /// `get_properties_no_lazy_init`: the property table without
    /// triggering initialization; an initialized proxy forwards to its
    /// real instance.
    pub fn object_props_no_init(&mut self, o: &ZObj) -> ZArray {
        if o.flags() & crate::object::oflags::LAZY_PROXY != 0
            && crate::builtins::lazy::initialized(o)
        {
            let inst = crate::builtins::lazy::get_instance(o);
            return self.object_props_no_init(&inst);
        }
        // std_get_properties: the object's own declared + dynamic
        // properties, without any `get_properties` handler
        self.object_std_props(o, true)
    }

    /// `rebuild_object_properties_internal`: one entry per slot, mangled name
    /// from the slot's own property info, so a private property redeclared in
    /// a child contributes both slots.
    pub fn object_slot_table(&mut self, o: &ZObj) -> ZArray {
        let ce = o.ce().clone();
        let mut entries = Vec::new();
        let props = o.props.borrow();
        for info in &ce.slots {
            let key = Key::Str(mangle_prop_name(info));
            // a frozen copy of this declared value is already in `dyn_props`
            if o.frozen_prop(&key) {
                continue;
            }
            let v = &props[info.slot as usize];
            if v.is_undef() {
                continue;
            }
            entries.push((key, v.clone()));
        }
        drop(props);
        if let Some(d) = o.dyn_props.borrow().as_ref() {
            for (k, v) in d.iter() {
                entries.push((k.clone(), v.clone()));
            }
        }
        o.order_props(&mut entries);
        ZArray::from_entries(entries)
    }

    /// `zho_build_properties_ex(zobj, check_access=false, ...)`: the
    /// parent-first walk of `properties_info`. The consumers differ in whether
    /// each hooked entry is read through read_property (and so runs the get
    /// hook) and in how a mangled private/protected name is presented.
    pub(crate) fn hooked_object_props(&mut self, o: &ZObj, purpose: HookedProps) -> ZArray {
        let entries = self.hooked_object_prop_entries(o, purpose, true);
        #[cfg(all(unix, feature = "ext-ev"))]
        if crate::builtins::ev::has_object_properties(o) {
            return ZArray::from_property_buckets(entries);
        }
        ZArray::from_entries(entries)
    }

    /// The `(name, value)` pairs of `zho_build_properties_ex`.
    pub(crate) fn hooked_object_prop_entries(
        &mut self,
        o: &ZObj,
        purpose: HookedProps,
        include_dynamic: bool,
    ) -> Vec<(Key, Zval)> {
        let ce = o.ce().clone();
        // parents top to bottom
        let mut chain: Vec<Rc<ClassEntry>> = Vec::new();
        let mut c = Some(ce.clone());
        while let Some(x) = c {
            c = x.parent.clone();
            chain.push(x);
        }
        let mut entries: Vec<(ZStr, Zval)> = Vec::new();
        #[cfg(all(unix, feature = "ext-ev"))]
        let cached = crate::builtins::ev::cached_properties(o);
        for pce in chain.iter().rev() {
            for info in pce.props.values() {
                if info.is_static() {
                    continue;
                }
                let mut name = mangle_prop_name(info);
                // JSON skips every mangled (non-public) member outright
                if purpose == HookedProps::Json && name.as_bytes().first() == Some(&0) {
                    continue;
                }
                // a protected parent property promoted to public keeps the
                // child's unmangled position
                let unmangled = match name.as_bytes().first() {
                    Some(0) => ZStr::from_slice(unmangle(name.as_bytes()).1),
                    _ => name.clone(),
                };
                if let Some(child) = ce.props.get(&unmangled)
                    && child.flags & acc::PUBLIC != 0
                    && info.flags & acc::PROTECTED != 0
                {
                    name = unmangled;
                }
                if info.has_hooks()
                    && let HookedProps::ObjectVars(scope) = purpose
                {
                    let scope = scope.map(crate::class::class_by_id);
                    if !self.prop_name_accessible(&ce, &name, scope.as_ref()) {
                        continue;
                    }
                }
                let val = if info.has_hooks() {
                    if info.is_virtual() {
                        // no backing slot: only the get hook has a value
                        if info.hooks[0].is_none() {
                            continue;
                        }
                        let n = info.name.clone();
                        let v = self.read_hooked_enumeration_value(o, info, &n);
                        if self.exception.is_some() {
                            continue;
                        }
                        v.deref()
                    } else {
                        let v = o.props.borrow()[info.slot as usize].clone();
                        if v.is_undef() {
                            continue;
                        }
                        let n = info.name.clone();
                        let r = self.read_hooked_enumeration_value(o, info, &n);
                        if self.exception.is_some() {
                            continue;
                        }
                        r.deref()
                    }
                } else if info.is_virtual() {
                    // a virtual property has no backing value to report
                    continue;
                } else {
                    #[cfg(all(unix, feature = "ext-ev"))]
                    let v = (info.name.as_bytes() == b"data")
                        .then(|| crate::builtins::ev::declared_data(o, false))
                        .flatten()
                        .unwrap_or_else(|| o.props.borrow()[info.slot as usize].clone());
                    #[cfg(not(all(unix, feature = "ext-ev")))]
                    let v = o.props.borrow()[info.slot as usize].clone();
                    if v.is_undef() {
                        continue;
                    }
                    v.deref()
                };
                if let Some(e) = entries.iter_mut().find(|(n, _)| *n == name) {
                    e.1 = val;
                } else {
                    entries.push((name, val));
                }
            }
        }
        // dynamic properties follow, skipping the indirect backing slots
        #[cfg(all(unix, feature = "ext-ev"))]
        if include_dynamic && let Some(table) = cached {
            for (k, v) in table.iter() {
                if let Key::Str(s) = &*k {
                    entries.push((s.clone(), v.clone()));
                }
            }
        }
        if include_dynamic && let Some(d) = o.dyn_props.borrow().as_ref() {
            for (k, v) in d.iter() {
                if v.is_undef() {
                    continue;
                }
                let Key::Str(s) = &*k else { continue };
                if ce.props.contains_key(s) {
                    continue;
                }
                entries.push((s.clone(), v.clone()));
            }
        }
        entries.into_iter().map(|(n, v)| (Key::Str(n), v)).collect()
    }

    /// The declared + dynamic properties, without any `get_properties` handler.
    ///
    /// `for_debug` selects `PROP_PURPOSE_DEBUG`, which does not
    /// initialize a lazy object; every other purpose does.
    pub fn object_std_props(&mut self, o: &ZObj, for_debug: bool) -> ZArray {
        self.object_std_props_with(o, for_debug, None)
    }

    pub(crate) fn object_std_props_with(
        &mut self,
        o: &ZObj,
        for_debug: bool,
        overlay: Option<&ZArray>,
    ) -> ZArray {
        if crate::builtins::lazy::must_init(o)
            && !for_debug
            && let Some(inst) = crate::builtins::lazy::init_lazy(self, o)
        {
            return self.object_std_props_with(&inst, for_debug, overlay);
        }
        let ce = o.ce().clone();
        let mut entries = Vec::new();
        let props = o.props.borrow();
        for info in &ce.slots {
            let key = Key::Str(mangle_prop_name(info));
            let v = &props[info.slot as usize];
            let value = if v.is_undef() {
                // PHP's standard table retains the bucket for an unset slot.
                let Some(value) = overlay.and_then(|table| table.query(&key, Zval::clone)) else {
                    continue;
                };
                value
            } else {
                v.clone()
            };
            entries.push((key, value));
        }
        drop(props);
        if let Some(d) = o.dyn_props.borrow().as_ref() {
            // integer keys survive here: object_properties_load inserts them
            // with hash_index_update during unserialize
            for (k, v) in d.iter() {
                entries.push((k.clone(), v.clone()));
            }
        }
        o.order_props(&mut entries);
        let mut properties = ZArray::from_entries(entries);
        if let Some(overlay) = overlay {
            for (key, value) in overlay.iter() {
                properties.set(key.clone(), value.clone());
            }
        }
        properties
    }
}

/// Both callers have ruled out a custom order and dynamic properties.
/// Preserve the declared capacity even for uninitialized slots.
#[inline]
pub(crate) fn declared_properties_array(ce: &ClassEntry, props: &[Zval]) -> ZArray {
    DeclaredCastKeys::for_class(ce).to_array::<true>(props, 0)
}

impl DeclaredCastKeys {
    #[inline]
    fn for_class(ce: &ClassEntry) -> &Self {
        ce.declared_cast_keys
            .get_or_init(|| Box::new(Self::new(&ce.slots)))
    }

    #[cold]
    pub(super) fn new(slots: &[PropInfoRef]) -> Self {
        let layout =
            DeclaredKeyLayout::new(slots.iter().map(|info| mangle_prop_name(info)).collect());
        if slots
            .iter()
            .enumerate()
            .all(|(i, info)| info.slot as usize == i)
        {
            Self::Dense(layout)
        } else {
            Self::Indexed(layout, slots.iter().map(|info| info.slot).collect())
        }
    }

    // A dynamic property builds the properties hash, which preserves even
    // sole references. Reserve space for the appended keys in the same table.
    #[inline(never)]
    fn with_dynamic(ce: &ClassEntry, props: &[Zval], dynamic: &ZArray) -> ZArray {
        let mut out = if ce.slots.iter().all(|p| props[p.slot as usize].is_undef()) {
            // Numeric dynamic keys can still form a packed array.
            ZArray::with_capacity(dynamic.len())
        } else {
            Self::for_class(ce).to_array::<false>(props, dynamic.len())
        };
        for (key, value) in dynamic.iter() {
            let key = match &*key {
                Key::Str(s) => Key::from_zstr(s),
                key => key.clone(),
            };
            out.set(key, value.clone());
        }
        out
    }

    #[inline]
    pub(super) fn to_array<const SEPARATE: bool>(&self, props: &[Zval], extra: usize) -> ZArray {
        match self {
            Self::Dense(layout) => ZArray::from_declared_unique_str_keys::<SEPARATE>(
                layout,
                props[..layout.keys().len()].iter(),
                extra,
            ),
            Self::Indexed(layout, slots) => {
                Self::indexed_array::<SEPARATE>(layout, slots, props, extra)
            }
        }
    }

    // Keep the indexed slot bounds checks out of the contiguous copy loop.
    #[inline(never)]
    fn indexed_array<const SEPARATE: bool>(
        layout: &DeclaredKeyLayout,
        slots: &[u32],
        props: &[Zval],
        extra: usize,
    ) -> ZArray {
        ZArray::from_declared_unique_str_keys::<SEPARATE>(
            layout,
            slots.iter().map(|&slot| &props[slot as usize]),
            extra,
        )
    }
}

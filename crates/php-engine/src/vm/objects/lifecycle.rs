//! Object instantiation and cloning.

use std::rc::Rc;

use super::check_protected;
use crate::array::{BoxArray, ZArray};
use crate::class::{ClassEntry, cflags};
use crate::func::{Func, acc};
use crate::object::{Extra, ZObj, oflags};
use crate::vm::Vm;
use crate::zval::Zval;

/// `get_function_root_class(fn)` for an inherited method: PHP follows
/// `fn->prototype`, which is the topmost ancestor that declares the method
/// (`child->prototype = parent->prototype ?: parent`). This VM has no
/// prototype field, so walk the parent chain instead.
fn method_root_class(f: &Func) -> Option<Rc<ClassEntry>> {
    let mut root = f.scope.map(crate::class::class_by_id)?;
    loop {
        let Some(parent) = root.parent.clone() else {
            return Some(root);
        };
        if !parent
            .methods
            .contains_key(f.name.as_bytes().to_ascii_lowercase().as_slice())
        {
            return Some(root);
        }
        root = parent;
    }
}

impl Vm<'_> {
    /// Allocate an object with default property values (no constructor).
    pub fn instantiate_raw(&mut self, ce: &Rc<ClassEntry>) -> ZObj {
        if !ce.defaults_ready.get() {
            self.init_class_defaults(ce);
        }
        let mut create = ce.builtin.and_then(|b| b.create);
        if create.is_none()
            && ce.builtin.is_some_and(|handlers| {
                self.extension_registry()
                    .class_definition(handlers.name.as_bytes())
                    .is_some()
            })
        {
            let mut parent = ce.parent.clone();
            while let Some(class) = parent {
                create = class.builtin.and_then(|handlers| handlers.create);
                if create.is_some() {
                    break;
                }
                parent = class.parent.clone();
            }
        }
        let o = ZObj::from_defaults_with(ce.clone(), || match create {
            Some(create) => create(self, ce),
            None => Extra::None,
        });
        if !matches!(*o.extra.borrow(), Extra::None) {
            let native_dtor = ce.builtin.is_some_and(|handlers| {
                self.extension_registry()
                    .class_definition(handlers.name.as_bytes())
                    .is_some()
            }) && o.native_destructor().is_some();
            #[cfg(feature = "ext-intl")]
            let native_dtor =
                native_dtor || crate::builtins::intl::uconverter::is_callback_object(&o);
            if native_dtor {
                o.set_flag(crate::object::oflags::NATIVE_DTOR);
            }
            if crate::builtins::classobj::is_weakmap(&o) {
                crate::builtins::classobj::register_map(&o);
            }
        }
        o
    }

    /// `object_init_ex` checks + allocation.
    pub fn instantiate(&mut self, ce: &Rc<ClassEntry>) -> Option<ZObj> {
        if ce.plain_instantiation && ce.defaults_ready.get() && ce.statics_ready.get() {
            let object = ZObj::from_defaults(ce);
            return self.exception.is_none().then_some(object);
        }
        if ce.flags & cflags::NOT_INSTANTIABLE != 0 {
            let what = if ce.is_interface() {
                "interface"
            } else if ce.is_trait() {
                "trait"
            } else if ce.is_enum() {
                "enum"
            } else {
                "abstract class"
            };
            self.plain_error(format!("Cannot instantiate {what} {}", ce.name.c_str()));
            return None;
        }
        if let Some(b) = ce.builtin {
            if let Some(msg) = b.ctor_error {
                self.plain_error(msg);
                return None;
            }
            if b.no_new {
                // `closures.c` vs `generators.c`/`fibers.c`
                if ce.name.as_bytes().eq_ignore_ascii_case(b"closure") {
                    self.plain_error(format!(
                        "Instantiation of class {} is not allowed",
                        ce.name.c_str()
                    ));
                } else {
                    self.plain_error(format!(
                        "The \"{}\" class is reserved for internal use and cannot be manually instantiated",
                        ce.name.c_str()
                    ));
                }
                return None;
            }
        }
        // `row_get_ctor`: looking up the constructor of PDORow throws
        if crate::builtins::pdo::ctor_refusal(self, ce) {
            return None;
        }
        if !self.ensure_class_constants(ce) {
            return None;
        }
        // `update_class_constants` also evaluates static-property ASTs,
        // so `new` reports an undefined constant in the default
        if !self.init_statics(ce) {
            return None;
        }
        let o = self.instantiate_raw(ce);
        if self.exception.is_some() {
            return None;
        }
        if ce.is_subclass_of_name(b"throwable") {
            self.init_exception_object(&o);
        }
        Some(o)
    }

    pub fn new_stdclass(&mut self) -> ZObj {
        let ce = self.find_class_noload(b"stdclass").unwrap();
        ZObj::new(ce, Vec::new(), Extra::None)
    }

    /// A property reference only the source object holds is copied as its
    /// value, so a later write does not alias the original (bug #68262). A
    /// reference something else still aliases is shared. This also applies
    /// to typed properties (variables.c, zval_add_ref).
    #[inline(always)]
    pub(crate) fn separate_clone_prop(v: &Zval) -> Zval {
        crate::kernel::vec::clone_separated_slot(v)
    }

    /// `objects_clone_obj` + __clone.
    pub fn clone_object(&mut self, o: &ZObj) -> Option<ZObj> {
        // Only a non-public __clone needs the executing frame's scope.
        let scope = o.ce().magic.clone.as_ref().and_then(|method| {
            if method.flags & (acc::PRIVATE | acc::PROTECTED) == 0 {
                return None;
            }
            let fi = self.user_frame_idx().unwrap_or(self.frames.len() - 1);
            self.scope_of(fi)
        });
        self.clone_object_scoped(o, scope.as_ref())
    }

    /// CLONE / clone(): `scope` is the executing class scope.
    pub fn clone_object_scoped(
        &mut self,
        o: &ZObj,
        scope: Option<&Rc<ClassEntry>>,
    ) -> Option<ZObj> {
        let ce = o.ce();
        let plain = !ce.has_internal_handlers && matches!(*o.extra.borrow(), Extra::None);
        if ce.is_enum()
            || ce.builtin.is_some_and(|b| b.no_clone)
            || (!plain && crate::builtins::spl_directory::uncloneable(ce))
        {
            self.plain_error(format!(
                "Trying to clone an uncloneable object of class {}",
                ce.name.c_str()
            ));
            return None;
        }
        // the native state is not cloneable (a `CurlHandle` duphandles)
        #[cfg(feature = "ext-curl")]
        if !plain && let Some(e) = crate::builtins::curl::clone_data(self, o) {
            let n = ZObj::from_slice_owned(ce.clone(), o.props.borrow(), e);
            n.clone_slot_flags_from(o);
            if o.flags() & crate::object::oflags::HAS_UNSET_PROP != 0 {
                n.set_flag(crate::object::oflags::HAS_UNSET_PROP);
            }
            *n.dyn_props.borrow_mut() = o.dyn_props.borrow().clone();
            return Some(n);
        }
        if let Some(c) = &ce.magic.clone
            && c.flags & (acc::PRIVATE | acc::PROTECTED) != 0
        {
            let ok = if c.flags & acc::PRIVATE != 0 {
                scope.map(|s| s.id) == c.scope
            } else {
                method_root_class(c).is_some_and(|r| check_protected(&r, scope))
            };
            if !ok {
                self.method_access_error(c, scope);
                return None;
            }
        }
        let lazy = crate::builtins::lazy::is_lazy(o);
        if crate::builtins::lazy::is_lazy_uninit(o) {
            crate::builtins::lazy::init_lazy(self, o)?;
        }
        if lazy {
            // lazy_object_clone: a proxy clones the proxy shell and its
            // real instance, and never calls __clone
            return crate::builtins::lazy::clone_object(self, o);
        }
        let n = if plain {
            o.clone_with_extra(Extra::None)
        } else {
            // Native clone handlers can run user callbacks on the original.
            let extra = crate::builtins::classes::clone_extra(self, o)?;
            let n = o.clone_with_extra(extra);
            let native_dtor = ce.builtin.is_some_and(|handlers| {
                self.extension_registry()
                    .class_definition(handlers.name.as_bytes())
                    .is_some()
            }) && n.native_destructor().is_some();
            #[cfg(feature = "ext-intl")]
            let native_dtor =
                native_dtor || crate::builtins::intl::uconverter::is_callback_object(&n);
            if native_dtor {
                n.set_flag(oflags::NATIVE_DTOR);
            }
            if crate::builtins::classobj::is_weakmap(&n) {
                crate::builtins::classobj::register_map(&n);
            }
            n
        };
        n.clone_slot_flags_from(o);
        if let Some(a) = o.dyn_props.borrow().as_ref() {
            let mut out = ZArray::new();
            for (k, v) in a.iter() {
                out.set(k.clone(), Self::separate_clone_prop(&v));
            }
            *n.dyn_props.borrow_mut() = Some(BoxArray::new(out));
        }
        if o.flags() & crate::object::oflags::PROPS_FROZEN != 0 {
            n.set_flag(crate::object::oflags::PROPS_FROZEN);
        }
        if let Some(c) = ce.magic.clone.clone() {
            crate::builtins::classes::enter_clone(self, &n);
            let r = self.call_method_func(n.clone(), c, Vec::new());
            crate::builtins::classes::leave_clone(self, &n);
            r?;
        }
        Some(n)
    }
}

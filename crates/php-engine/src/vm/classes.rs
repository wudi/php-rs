//! Class declaration and linking (`zend_inheritance.c`, `zend_do_link_class`),
//! class constants, default properties and static members.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::array::FastIndexMap as IndexMap;

use super::errors::set_ex_prop;
use super::{E, Vm};
use crate::class::{
    ClassConst, ClassEntry, ClassEntryData, ClassId, Magic, PropInfo, PropInfoRef, cflags,
    class_by_id, class_count, register_class, register_next_class, reserve_class_id,
};
use crate::compile::{ClassDecl, TraitRule};
use crate::constexpr::{CClass, CExpr};
use crate::func::{Func, FuncBody, FuncRef, acc};
use crate::zval::{ZStr, Zval};

pub fn valid_class_name(name: &[u8]) -> bool {
    !name.is_empty()
        && name
            .iter()
            .all(|&c| c == b'\\' || c == b'_' || c >= 0x80 || c.is_ascii_alphanumeric())
        && !name[0].is_ascii_digit()
}

/// The same class reference, as written (`self`/`static` are distinct names
/// even though both resolve to the using class).
fn same_class_ref(a: &CClass, b: &CClass) -> bool {
    match (a, b) {
        (CClass::SelfRef, CClass::SelfRef)
        | (CClass::Parent, CClass::Parent)
        | (CClass::Static, CClass::Static) => true,
        (CClass::Named { name: x, .. }, CClass::Named { name: y, .. }) => x.eq_ignore_ascii_case(y),
        _ => false,
    }
}

fn kind_name(ce: &ClassEntry) -> &'static str {
    if ce.is_interface() {
        "interface"
    } else if ce.is_trait() {
        "trait"
    } else if ce.is_enum() {
        "enum"
    } else {
        "class"
    }
}

fn kind_name_cap(ce: &ClassEntry) -> &'static str {
    if ce.is_interface() {
        "Interface"
    } else if ce.is_trait() {
        "Trait"
    } else if ce.is_enum() {
        "Enum"
    } else {
        "Class"
    }
}

/// Builder state while linking a class.
struct Builder {
    props: IndexMap<ZStr, PropInfoRef>,
    slots: Vec<PropInfoRef>,
    defaults_n: usize,
    statics: Vec<Rc<RefCell<Zval>>>,
    consts: IndexMap<ZStr, Rc<ClassConst>>,
    methods: IndexMap<ZStr, FuncRef>,
    interfaces: Vec<Rc<ClassEntry>>,
}

/// True when `e` depends only on compile-time literals and pure operators
/// (no runtime constants, class constants, `new`, or closures), so its
/// evaluated value is identical across requests.
fn is_pure_const_cexpr(e: &CExpr) -> bool {
    match e {
        CExpr::Lit(_) => true,
        CExpr::Array(items, _) => items.iter().all(|it| {
            it.key.as_ref().is_none_or(is_pure_const_cexpr) && is_pure_const_cexpr(&it.val)
        }),
        CExpr::Binary(_, a, b, _) | CExpr::And(a, b) | CExpr::Or(a, b) | CExpr::Coalesce(a, b) => {
            is_pure_const_cexpr(a) && is_pure_const_cexpr(b)
        }
        CExpr::Not(a) | CExpr::BitNot(a) | CExpr::Neg(a) | CExpr::Plus(a) | CExpr::Cast(_, a) => {
            is_pure_const_cexpr(a)
        }
        CExpr::Ternary(a, b, c) => {
            is_pure_const_cexpr(a)
                && b.as_ref().is_none_or(|x| is_pure_const_cexpr(x))
                && is_pure_const_cexpr(c)
        }
        CExpr::Dim(a, b, _) => is_pure_const_cexpr(a) && is_pure_const_cexpr(b),
        _ => false,
    }
}

impl Vm<'_> {
    /// Report a link-time fatal error at the class declaration.
    fn link_error(&mut self, msg: String, decl: &ClassDecl) {
        self.error_at(
            E::COMPILE_ERROR,
            &msg,
            decl.filename.clone(),
            decl.line_start,
        );
    }

    /// A method-level link error is reported at the declaring method's line
    /// (`func_filename`/`func_lineno` in zend_inheritance.c).
    fn func_error(&mut self, msg: String, f: &Func, decl: &ClassDecl) {
        let file = f
            .op_array()
            .map(|o| o.filename.clone())
            .unwrap_or(decl.filename.clone());
        self.error_at(E::COMPILE_ERROR, &msg, file, f.line_start);
    }

    /// A trait `as`/`insteadof` rule error is reported at the class header
    /// (`zend_traits_init_trait_structures` runs while the class links).
    fn rule_error(&mut self, msg: String, decl: &ClassDecl) {
        self.link_error(msg, decl);
    }

    pub fn declare_function(&mut self, f: FuncRef) {
        let f = if let Some(state) = &self.preload_request {
            state.declared_function(f)
        } else {
            f
        };
        let lc = f.name.to_ascii_lowercase();
        if let Some((pf, pl)) = self.ext.opcache.preloaded_functions.get(lc.as_bytes())
            && f.op_array().is_some_and(|o| o.filename == *pf)
            && f.line_start == *pl
        {
            return;
        }
        if self.functions.contains_key(&lc) || self.builtin_fns.contains_key(lc.as_bytes()) {
            let (file, _) = self.current_location();
            let prev = self
                .functions
                .get(&lc)
                .and_then(|p| p.op_array().map(|o| (o.filename.clone(), p.line_start)));
            let msg = match prev {
                Some((pf, pl)) => format!(
                    "Cannot redeclare function {}() (previously declared in {}:{})",
                    f.name.c_str(),
                    pf.c_str(),
                    pl
                ),
                None => format!("Cannot redeclare function {}()", f.name.c_str()),
            };
            let _ = file;
            let line = f.line_start;
            let file = f.op_array().map(|o| o.filename.clone()).unwrap_or_default();
            self.error_at(E::COMPILE_ERROR, &msg, file, line);
            return;
        }
        self.user_function_order.push(lc.clone());
        self.functions.insert(lc, f);
    }

    /// DECLARE_CLASS: link and register a class. Returns the entry.
    pub fn declare_class(&mut self, decl: &ClassDecl, early: bool) -> Option<Rc<ClassEntry>> {
        self.declare_class_inner(decl, None, early)
    }

    pub(crate) fn declare_class_ref(
        &mut self,
        decl: &crate::compile::ClassDeclRef,
        early: bool,
    ) -> Option<Rc<ClassEntry>> {
        self.declare_class_inner(decl, Some(decl), early)
    }

    fn declare_class_inner(
        &mut self,
        decl: &ClassDecl,
        decl_ref: Option<&crate::compile::ClassDeclRef>,
        early: bool,
    ) -> Option<Rc<ClassEntry>> {
        let lc = decl.name.to_ascii_lowercase();
        if let Some((pf, pl)) = self.ext.opcache.preloaded_classes.get(lc.as_bytes())
            && decl.filename == *pf
            && decl.line_start == *pl
        {
            return self.classes.get(&lc).cloned();
        }
        let internal = decl.flags & cflags::INTERNAL != 0;
        if self.classes.contains_key(&lc)
            || (!internal && crate::builtins::classes::is_builtin_class(self, &lc))
        {
            // `zend_class_redeclaration_error` (zend_API.c:456) names the kind
            // of the entry that already exists, not of the new declaration
            let prev = self.classes.get(&lc).cloned();
            let what = match prev.as_ref() {
                Some(p) if p.is_interface() => "interface",
                Some(p) if p.is_trait() => "trait",
                Some(p) if p.is_enum() => "enum",
                Some(_) => "class",
                None if self.extension_registry().class_kind(&lc)
                    == Some(php_ast::ClassKind::Interface) =>
                {
                    "interface"
                }
                None if self.extension_registry().class_kind(&lc)
                    == Some(php_ast::ClassKind::Trait) =>
                {
                    "trait"
                }
                None if self.extension_registry().class_kind(&lc)
                    == Some(php_ast::ClassKind::Enum) =>
                {
                    "enum"
                }
                None => match crate::builtins::declarations::builtin_class_kind(&lc) {
                    Some(php_ast::ClassKind::Interface) => "interface",
                    Some(php_ast::ClassKind::Trait) => "trait",
                    Some(php_ast::ClassKind::Enum) => "enum",
                    _ => "class",
                },
            };
            // zend_class_redeclaration_error names the existing entry, so the
            // original spelling (`stdClass`) wins over the new declaration.
            let old_name = prev.as_ref().map(|p| p.name.c_str()).unwrap_or_else(|| {
                if let Some(definition) = self.extension_registry().class_definition(&lc) {
                    return definition.name.to_string();
                }
                // a not-yet-registered internal class still reports its
                // registry spelling (`stdClass`)
                let lc_text = String::from_utf8_lossy(&lc).into_owned();
                crate::builtins::class_registry::CLASSES
                    .iter()
                    .chain(crate::builtins::class_registry::INTERFACES.iter())
                    .find(|n| n.eq_ignore_ascii_case(&lc_text))
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| decl.name.c_str())
            });
            let msg = match prev
                .as_ref()
                .and_then(|p| p.filename.clone().map(|f| (f, p.line_start)))
            {
                Some((f, l)) => format!(
                    "Cannot redeclare {what} {old_name} (previously declared in {}:{})",
                    f.c_str(),
                    l
                ),
                None => format!("Cannot redeclare {what} {old_name}"),
            };
            let _ = early;
            self.link_error(msg, decl);
            return None;
        }
        let ce = match self.link_class(decl, decl_ref, early) {
            Some(ce) => ce,
            None => {
                // a failed link removes the class from the table
                // (`zend_hash_del` in zend_compile.c); the reserved slot keeps
                // the name for diagnostics
                self.linking.remove(&lc);
                self.classes.remove(&lc);
                self.recording_errors = None;
                return None;
            }
        };
        self.classes.insert(lc.clone(), ce.clone());
        self.class_order.push(lc.clone());
        // `ZEND_ACC_NEARLY_LINKED` path only: a class without unresolved
        // variance must not drain `CG(delayed_autoloads)` — those names belong
        // to a class still mid-`load_delayed_classes` above us on the stack.
        if self.unresolved_variance.contains(&ce.id) && !self.finish_delayed_variance(&ce) {
            // Variance resolution is still part of linking: a failure here
            // removes the class the same way a failed `zend_do_link_class`
            // would (so an autoloader's trailing `var_dump(new Self)` never
            // runs against a half-linked entry).
            self.classes.remove(&lc);
            self.class_order.pop();
            self.delayed_obligations.remove(&ce.id);
            self.unresolved_variance.remove(&ce.id);
            self.recording_errors = None;
            return None;
        }
        if !early {
            self.end_record_errors();
        }
        Some(ce)
    }

    fn link_class(
        &mut self,
        decl: &ClassDecl,
        decl_ref: Option<&crate::compile::ClassDeclRef>,
        early: bool,
    ) -> Option<Rc<ClassEntry>> {
        // taken first: linking may recursively load builtin parents
        let own_builtin = self.pending_builtin.take();
        let cacheable = self.fpm_fast_cache
            && decl_ref.is_some()
            && decl.flags & (cflags::ANON | cflags::INTERNAL) == 0
            && own_builtin.is_none();
        let use_direct_cache = cacheable
            && decl.kind == php_ast::ClassKind::Class
            && decl.parent.is_none()
            && decl.interfaces.is_empty()
            && decl.traits.is_empty()
            && !decl
                .methods
                .iter()
                .any(|m| m.name.eq_ignore_ascii_case(b"__toString"));
        if use_direct_cache {
            // These declarations have no dependency lookup which can observe
            // a pending class. Install a cache hit directly in its arena slot.
            let id = class_count() as ClassId;
            if !self.unresolved_variance.contains(&id)
                && let Some(ce) =
                    crate::compiled_cache::lookup_linked_class(decl, id, None, &[], &[])
                && register_next_class(ce.clone())
            {
                self.unlinked_uses.remove(&id);
                self.linking.remove(&ce.lcname);
                return Some(ce);
            }
        }

        let name = decl.name.clone();
        let mut flags = decl.flags;
        // `do_bind_class`/`zend_do_link_class`: the class enters the class table
        // before its parent (or anything else) is fetched, so an autoloader it
        // triggers can already see it -- unlinked, and (as in Zend) with its
        // parent only known by name.
        let id = reserve_class_id(&name);
        crate::class::register_unlinked_pending(id, &name, decl.parent.as_ref(), &decl.interfaces);
        self.linking.insert(name.to_ascii_lowercase(), id);
        self.classes
            .insert(name.to_ascii_lowercase(), crate::class::class_by_id(id));
        // A previous variance check may have recorded this CE in
        // `CG(unlinked_uses)` while it was still in the table from a failed
        // attempt; clear that marker for a fresh link (zend_do_link_class).
        self.unlinked_uses.remove(&id);
        // parent
        let parent = match &decl.parent {
            Some(p) => {
                let pc = match self.find_class(p) {
                    Some(c) => c,
                    None => {
                        if self.ext.opcache.preload_linking {
                            self.ext.opcache.preload_link_error = Some((
                                format!("Unknown parent {}", p.c_str()),
                                decl.filename.clone(),
                                decl.line_start,
                            ));
                            return None;
                        }
                        if self.exception.is_none() {
                            self.throw_error_bytes(
                                "Error",
                                &[b"Class \"".as_slice(), p, b"\" not found"].concat(),
                            );
                        }
                        self.check_unrecoverable_load_failure(id, &name);
                        return None;
                    }
                };
                if pc.is_interface() {
                    // an interface may extend another interface
                    if decl.kind != php_ast::ClassKind::Interface {
                        self.link_error(
                            format!(
                                "Class {} cannot extend interface {}",
                                name.c_str(),
                                pc.name.c_str()
                            ),
                            decl,
                        );
                        return None;
                    }
                } else if decl.kind == php_ast::ClassKind::Interface {
                    self.link_error(
                        format!(
                            "Interface {} cannot extend class {}",
                            name.c_str(),
                            pc.name.c_str()
                        ),
                        decl,
                    );
                    return None;
                }
                if pc.is_trait() {
                    self.link_error(
                        format!(
                            "Class {} cannot extend trait {}",
                            name.c_str(),
                            pc.name.c_str()
                        ),
                        decl,
                    );
                    return None;
                }
                if pc.is_enum() {
                    self.link_error(
                        format!(
                            "Class {} cannot extend enum {}",
                            name.c_str(),
                            pc.name.c_str()
                        ),
                        decl,
                    );
                    return None;
                }
                if pc.is_final() {
                    self.link_error(
                        format!(
                            "Class {} cannot extend final class {}",
                            name.c_str(),
                            pc.name.c_str()
                        ),
                        decl,
                    );
                    return None;
                }
                if pc.flags & cflags::READONLY != flags & cflags::READONLY {
                    let (a, b) = if flags & cflags::READONLY != 0 {
                        ("Readonly", "non-readonly")
                    } else {
                        ("Non-readonly", "readonly")
                    };
                    self.link_error(
                        format!(
                            "{a} class {} cannot extend {b} class {}",
                            name.c_str(),
                            pc.name.c_str()
                        ),
                        decl,
                    );
                    return None;
                }
                Some(pc)
            }
            None => None,
        };
        // interfaces
        let mut ifaces: Vec<Rc<ClassEntry>> = Vec::new();
        let mut iface_names = decl.interfaces.clone();
        if decl.kind == php_ast::ClassKind::Enum {
            // `zend_enum_add_interfaces`: UnitEnum/BackedEnum go last
            if decl.flags & cflags::INTERNAL != 0 && decl.enum_backing != 0 {
                // `zend_register_internal_enum` implements BackedEnum only
                iface_names.push(ZStr::from("BackedEnum"));
            } else {
                iface_names.push(ZStr::from("UnitEnum"));
                if decl.enum_backing != 0 {
                    iface_names.push(ZStr::from("BackedEnum"));
                }
            }
        }
        for iname in &iface_names {
            let ic = match self.find_class(iname) {
                Some(c) => c,
                None => {
                    if self.ext.opcache.preload_linking {
                        self.ext.opcache.preload_link_error = Some((
                            format!("Unknown interface {}", iname.c_str()),
                            decl.filename.clone(),
                            decl.line_start,
                        ));
                        return None;
                    }
                    if self.exception.is_none() {
                        self.throw_error_bytes(
                            "Error",
                            &[b"Interface \"".as_slice(), iname, b"\" not found"].concat(),
                        );
                    }
                    self.check_unrecoverable_load_failure(id, &name);
                    return None;
                }
            };
            if !ic.is_interface() {
                let msg = format!(
                    "{} cannot implement {} - it is not an interface",
                    name.c_str(),
                    ic.name.c_str()
                );
                self.link_error(msg, decl);
                return None;
            }
            if ifaces.iter().any(|x| x.id == ic.id) {
                self.link_error(
                    format!(
                        "{} {} cannot implement previously implemented interface {}",
                        match decl.kind {
                            php_ast::ClassKind::Interface => "Interface",
                            php_ast::ClassKind::Enum => "Enum",
                            _ => "Class",
                        },
                        name.c_str(),
                        ic.name.c_str()
                    ),
                    decl,
                );
                return None;
            }
            // non-enum classes cannot implement UnitEnum / BackedEnum
            if !matches!(
                decl.kind,
                php_ast::ClassKind::Enum | php_ast::ClassKind::Interface
            ) && (ic.lcname.as_bytes() == b"unitenum" || ic.lcname.as_bytes() == b"backedenum")
            {
                self.link_error(
                    format!(
                        "Non-enum class {} cannot implement interface {}",
                        name.c_str(),
                        ic.name.c_str()
                    ),
                    decl,
                );
                return None;
            }
            // `zend_implement_backed_enum`: a pure enum cannot implement BackedEnum
            if decl.kind == php_ast::ClassKind::Enum
                && decl.enum_backing == 0
                && ic.lcname.as_bytes() == b"backedenum"
            {
                self.link_error(
                    format!(
                        "Non-backed enum {} cannot implement interface {}",
                        name.c_str(),
                        ic.name.c_str()
                    ),
                    decl,
                );
                return None;
            }
            // `zend_implement_throwable`: only a class whose root ancestor is
            // Exception or Error may implement Throwable; interfaces are
            // exempt (do_interface_implementation skips them)
            if decl.kind != php_ast::ClassKind::Interface && ic.lcname.as_bytes() == b"throwable" {
                // root starts at the class itself (Error/Exception are roots)
                let mut root = parent.clone();
                while let Some(p) = root.as_ref().and_then(|c| c.parent.clone()) {
                    root = Some(p);
                }
                let root_name = root
                    .as_ref()
                    .map(|r| r.lcname.as_bytes().to_vec())
                    .unwrap_or_else(|| name.as_bytes().to_ascii_lowercase());
                let rooted = root_name == b"exception" || root_name == b"error";
                if !rooted {
                    let msg = if decl.kind == php_ast::ClassKind::Enum {
                        format!(
                            "Enum {} cannot implement interface {}",
                            name.c_str(),
                            ic.name.c_str()
                        )
                    } else {
                        format!(
                            "Class {} cannot implement interface {}, extend Exception or Error instead",
                            name.c_str(),
                            ic.name.c_str()
                        )
                    };
                    self.link_error(msg, decl);
                    return None;
                }
            }
            // `implement_date_interface_handler` (ext/date/php_date.c:1704):
            // only DateTime/DateTimeImmutable descendants may implement it
            if decl.kind == php_ast::ClassKind::Class
                && ic.lcname.as_bytes() == b"datetimeinterface"
                && self
                    .extension_registry()
                    .class_definition(ic.lcname.as_bytes())
                    .is_none()
                && decl.flags & cflags::INTERNAL == 0
            {
                let mut anc = parent.clone();
                let mut is_date = false;
                while let Some(a) = anc {
                    if a.lcname.as_bytes() == b"datetime"
                        || a.lcname.as_bytes() == b"datetimeimmutable"
                    {
                        is_date = true;
                        break;
                    }
                    anc = a.parent.clone();
                }
                if !is_date {
                    self.link_error(
                        "DateTimeInterface can't be implemented by user classes".into(),
                        decl,
                    );
                    return None;
                }
            }
            ifaces.push(ic);
        }
        // traits
        let mut traits: Vec<Rc<ClassEntry>> = Vec::new();
        for tname in &decl.traits {
            let tc = match self.find_class(tname) {
                Some(c) => c,
                None => {
                    if self.ext.opcache.preload_linking {
                        self.ext.opcache.preload_link_error = Some((
                            format!("Unknown trait {}", tname.c_str()),
                            decl.filename.clone(),
                            decl.line_start,
                        ));
                        return None;
                    }
                    if self.exception.is_none() {
                        self.throw_error_bytes(
                            "Error",
                            &[b"Trait \"".as_slice(), tname, b"\" not found"].concat(),
                        );
                    }
                    return None;
                }
            };
            if !tc.is_trait() {
                // `zend_do_traits_method_binding` throws this, so the class
                // link aborts with an uncaught Error instead of a compile fatal
                self.throw_error_bytes(
                    "Error",
                    format!(
                        "{} cannot use {} - it is not a trait",
                        name.c_str(),
                        tc.name.c_str()
                    )
                    .as_bytes(),
                );
                // the error carries the declaration's location
                if let Some(ex) = self.exception.take() {
                    set_ex_prop(
                        &ex,
                        crate::vm::errors::EX_FILE,
                        Zval::Str(decl.filename.clone()),
                    );
                    set_ex_prop(
                        &ex,
                        crate::vm::errors::EX_LINE,
                        Zval::Long(decl.line_start as i64),
                    );
                    self.exception = Some(ex);
                }
                return None;
            }
            if tc.flags & cflags::DEPRECATED != 0 {
                // `zend_use_of_deprecated_trait` (zend_inheritance.c:3545);
                // the message names the class that uses the trait
                if let Some((since, message)) = deprecation_suffix(self, &tc.attrs, Some(&tc)) {
                    let mut msg = format!(
                        "Trait {} used by {} is deprecated",
                        tc.name.c_str(),
                        name.c_str()
                    );
                    if !since.is_empty() {
                        msg.push_str(&format!(" since {since}"));
                    }
                    if !message.is_empty() {
                        msg.push_str(&format!(", {message}"));
                    }
                    let file = decl.filename.clone();
                    self.error_at(E::USER_DEPRECATED, &msg, file, decl.line_start);
                    if self.exception.is_some() {
                        return None;
                    }
                }
            }
            traits.push(tc);
        }

        // `add_stringable_interface` happens before inheritance checks in
        // Zend, so the unlinked view used by variance must expose it too.
        // traits cannot implement interfaces; Stringable is added to the
        // using class once the trait method is copied in (below)
        if decl.kind != php_ast::ClassKind::Trait
            && decl
                .methods
                .iter()
                .any(|m| m.name.eq_ignore_ascii_case(b"__toString"))
            && !ifaces
                .iter()
                .any(|i| i.name.eq_ignore_ascii_case(b"Stringable"))
            && let Some(stringable) = self.find_class(b"Stringable")
        {
            ifaces.push(stringable);
        }

        if !early {
            let _ = self.begin_record_errors();
        }
        if cacheable
            && !use_direct_cache
            && !self.unresolved_variance.contains(&id)
            && !parent
                .as_ref()
                .is_some_and(|p| self.unresolved_variance.contains(&p.id))
            && !ifaces
                .iter()
                .any(|ic| self.unresolved_variance.contains(&ic.id))
            && let Some(ce) = crate::compiled_cache::lookup_linked_class(
                decl,
                id,
                parent.as_ref(),
                &ifaces,
                &traits,
            )
        {
            register_class(ce.clone());
            self.linking.remove(&ce.lcname);
            return Some(ce);
        }

        // the parent is known now: `unlinked_instanceof` follows it from here.
        // `self.classes` holds the *previous* placeholder, so refresh it.
        crate::class::register_unlinked(id, &name, parent.clone(), ifaces.clone(), decl.flags);
        self.classes
            .insert(name.to_ascii_lowercase(), crate::class::class_by_id(id));
        // `add_dependency_obligation`: a parent / interface that is still
        // nearly-linked (unresolved variance) must finish before this class
        // does — otherwise a child of a delayed class can complete and dump
        // itself before the parent's variance fatal fires.
        if let Some(p) = &parent
            && self.unresolved_variance.contains(&p.id)
        {
            self.unresolved_variance.insert(id);
            self.delayed_obligations
                .entry(id)
                .or_default()
                .push(VarianceObligation::Dependency { dependency: p.id });
        }
        for ic in &ifaces {
            if self.unresolved_variance.contains(&ic.id) {
                self.unresolved_variance.insert(id);
                self.delayed_obligations
                    .entry(id)
                    .or_default()
                    .push(VarianceObligation::Dependency { dependency: ic.id });
            }
        }
        let mut b = Builder {
            props: IndexMap::default(),
            slots: Vec::new(),
            defaults_n: 0,
            statics: Vec::new(),
            consts: IndexMap::default(),
            methods: IndexMap::default(),
            interfaces: Vec::new(),
        };

        // inherit from parent
        if let Some(p) = &parent {
            b.props = p.props.clone();
            b.slots = p.slots.clone();
            b.defaults_n = p.slots.len();
            b.statics = p.statics.clone();
            for (k, c) in &p.consts {
                if c.flags & acc::PRIVATE == 0 {
                    b.consts.insert(k.clone(), c.clone());
                }
            }
            b.methods = p.methods.clone();
            b.interfaces = p.interfaces.clone();
        }
        // `zend_do_inherit_interfaces`: an internal class appends the parent's
        // interface list in reverse
        if decl.flags & cflags::INTERNAL != 0 {
            b.interfaces.reverse();
        }

        // `zend_traits_init_trait_structures`: every `as`/`insteadof` rule is
        // validated against the traits actually used, and `insteadof` builds one
        // exclusion set per trait. This runs before the parent is merged in, so
        // a named class may be any class Zend can see, trait or not.
        let mut exclude_tables: Vec<Vec<ZStr>> = vec![Vec::new(); traits.len()];
        {
            let trait_num = |vm: &mut Vm, n: &ZStr| -> Result<usize, ()> {
                let Some(t) = vm.find_class(n) else {
                    let msg = format!("Could not find trait {}", n.c_str());
                    vm.rule_error(msg, decl);
                    return Err(());
                };
                if !t.is_trait() {
                    let msg = format!(
                        "Class {} is not a trait, Only traits may be used in 'as' and 'insteadof' statements",
                        t.name.c_str()
                    );
                    vm.rule_error(msg, decl);
                    return Err(());
                }
                match traits.iter().position(|x| x.id == t.id) {
                    Some(i) => Ok(i),
                    None => {
                        let msg = format!(
                            "Required Trait {} wasn't added to {}",
                            t.name.c_str(),
                            name.c_str()
                        );
                        vm.rule_error(msg, decl);
                        Err(())
                    }
                }
            };
            for r in &decl.trait_rules {
                match r {
                    TraitRule::Precedence {
                        trait_name,
                        method,
                        instead_of,
                    } => {
                        let Ok(ti) = trait_num(self, trait_name) else {
                            return None;
                        };
                        let lc = method.to_ascii_lowercase();
                        if !traits[ti].methods.contains_key(lc.as_bytes()) {
                            let msg = format!(
                                "A precedence rule was defined for {}::{} but this method does not exist",
                                traits[ti].name.c_str(),
                                method.c_str()
                            );
                            self.rule_error(msg, decl);
                            return None;
                        }
                        for io in instead_of {
                            let Ok(xi) = trait_num(self, io) else {
                                return None;
                            };
                            if xi == ti {
                                let msg = format!(
                                    "Inconsistent insteadof definition. The method {} is to be used from {}, but {} is also on the exclude list",
                                    method.c_str(),
                                    traits[ti].name.c_str(),
                                    traits[ti].name.c_str()
                                );
                                self.rule_error(msg, decl);
                                return None;
                            }
                            if exclude_tables[xi].contains(&lc) {
                                let msg = format!(
                                    "Failed to evaluate a trait precedence ({}). Method of trait {} was defined to be excluded multiple times",
                                    method.c_str(),
                                    traits[xi].name.c_str()
                                );
                                self.rule_error(msg, decl);
                                return None;
                            }
                            exclude_tables[xi].push(lc.clone());
                        }
                    }
                    TraitRule::Alias {
                        trait_name,
                        method,
                        alias,
                        ..
                    } => match trait_name {
                        Some(tn) => {
                            let Ok(ti) = trait_num(self, tn) else {
                                return None;
                            };
                            if !traits[ti]
                                .methods
                                .contains_key(method.to_ascii_lowercase().as_bytes())
                            {
                                let msg = format!(
                                    "An alias was defined for {}::{} but this method does not exist",
                                    traits[ti].name.c_str(),
                                    method.c_str()
                                );
                                self.rule_error(msg, decl);
                                return None;
                            }
                        }
                        None => {
                            let lc = method.to_ascii_lowercase();
                            let found: Vec<&Rc<ClassEntry>> = traits
                                .iter()
                                .filter(|t| t.methods.contains_key(lc.as_bytes()))
                                .collect();
                            if found.len() > 1 {
                                let (a, b) = (found[0], found[1]);
                                let msg = format!(
                                    "An alias was defined for method {}(), which exists in both {} and {}. Use {}::{} or {}::{} to resolve the ambiguity",
                                    method.c_str(),
                                    a.name.c_str(),
                                    b.name.c_str(),
                                    a.name.c_str(),
                                    method.c_str(),
                                    b.name.c_str(),
                                    method.c_str()
                                );
                                self.rule_error(msg, decl);
                                return None;
                            }
                            if found.is_empty() {
                                let msg = match alias {
                                    Some(al) => format!(
                                        "An alias ({}) was defined for method {}(), but this method does not exist",
                                        al.c_str(),
                                        method.c_str()
                                    ),
                                    None => format!(
                                        "The modifiers of the trait method {}() are changed, but this method does not exist. Error",
                                        method.c_str()
                                    ),
                                };
                                self.rule_error(msg, decl);
                                return None;
                            }
                        }
                    },
                }
            }
        }

        // own properties (enums get readonly `name` / `value`)
        let mut own_props: Vec<(crate::compile::PropDecl, Option<ZStr>)> = Vec::new();
        if decl.kind == php_ast::ClassKind::Enum {
            let mk = |n: &str, ty: crate::types::TypeDecl| crate::compile::PropDecl {
                name: ZStr::from(n),
                flags: acc::PUBLIC | acc::PROTECTED_SET | acc::READONLY,
                ty: Some(ty),
                default: None,
                hooks: [None, None],
                attrs: Vec::new(),
                doc: None,
                line: decl.line_start,
            };
            own_props.push((
                mk(
                    "name",
                    crate::types::TypeDecl::simple(crate::types::mask::STRING),
                ),
                None,
            ));
            if decl.enum_backing != 0 {
                own_props.push((
                    mk("value", crate::types::TypeDecl::simple(decl.enum_backing)),
                    None,
                ));
            }
        }
        own_props.extend(decl.props.iter().map(|p| (p.clone(), None)));
        // `zend_do_traits_property_binding`: a trait property that collides
        // with one the class already has must match it exactly, including the
        // default value. `origins` maps each inserted name to the class that
        // literally declared it, which is what the message names first.
        let mut prop_origins: IndexMap<ZStr, u32> = IndexMap::default();
        for p in &decl.props {
            prop_origins.insert(p.name.clone(), id);
        }
        for (pn, pi) in b.props.iter() {
            prop_origins.entry(pn.clone()).or_insert(pi.origin);
        }
        for t in &traits {
            for (pn, pi) in &t.props {
                if pi.ce != t.id {
                    continue;
                }
                if pi.hooks.iter().any(|h| h.is_some()) {
                    let colliding = own_props
                        .iter()
                        .find(|(p, _)| p.name == *pn)
                        .is_some_and(|(p, _)| p.hooks.iter().any(|h| h.is_some()))
                        || prop_origins.contains_key(pn)
                            && b.props
                                .get(pn)
                                .is_some_and(|p| p.hooks.iter().any(|h| h.is_some()));
                    if colliding {
                        let first = prop_origins.get(pn).copied().unwrap_or(id);
                        let msg = format!(
                            "{} and {} define the same hooked property (${}) in the composition of {}. Conflict resolution between hooked properties is currently not supported. Class was composed",
                            class_by_id(first).name.c_str(),
                            t.name.c_str(),
                            pn.c_str(),
                            name.c_str()
                        );
                        self.link_error(msg, decl);
                        return None;
                    }
                }
                // only the class's own declarations and earlier trait
                // properties collide; an inherited property is merely
                // shadowed (`zend_do_traits_property_binding` sees only the
                // table built so far, before `zend_do_inheritance`)
                // a default that is a trait's constant expression resolves
                // its `self` against the trait, so two traits' identical
                // expressions are only equal once both are bound to the class
                let mut default_matches = |a: &Option<CExpr>, b: &Option<CExpr>| match (a, b) {
                    (Some(CExpr::Lit(x)), Some(CExpr::Lit(y))) => {
                        super::ops::is_identical(self, x, y)
                    }
                    // the same expression: Zend's traits share the trait
                    // property's compiled form, so this is the same value
                    (
                        Some(CExpr::ClassConst {
                            class: ca,
                            name: na,
                            ..
                        }),
                        Some(CExpr::ClassConst {
                            class: cb,
                            name: nb,
                            ..
                        }),
                    ) => {
                        let leaf = |c: &CExpr| match c {
                            CExpr::Lit(Zval::Str(s)) => Some(s.clone()),
                            _ => None,
                        };
                        leaf(na).is_some() && leaf(na) == leaf(nb) && same_class_ref(ca, cb)
                    }
                    (None, None) => true,
                    _ => false,
                };
                let existing_own = own_props
                    .iter()
                    .position(|(p, _)| p.name == *pn)
                    .map(|i| &own_props[i].0);
                if let Some(cp) = existing_own
                    && cp.hooks.iter().any(|h| h.is_some()) == pi.hooks.iter().any(|h| h.is_some())
                    && !cp.hooks.iter().any(|h| h.is_some())
                    && cp.flags & (acc::PPP_MASK | acc::STATIC | acc::READONLY)
                        == pi.flags & (acc::PPP_MASK | acc::STATIC | acc::READONLY)
                    && cp.ty == pi.ty
                    && default_matches(&cp.default, &pi.default.borrow())
                {
                    // the same declaration arriving from two traits
                    continue;
                }
                let Some(cp) = existing_own else {
                    if decl.flags & cflags::READONLY != 0 && pi.flags & acc::READONLY == 0 {
                        self.link_error(
                            format!(
                                "Readonly class {} cannot use trait with a non-readonly property {}::${}",
                                name.c_str(),
                                t.name.c_str(),
                                pn.c_str()
                            ),
                            decl,
                        );
                        return None;
                    }
                    own_props.push((
                        crate::compile::PropDecl {
                            name: pn.clone(),
                            flags: pi.flags,
                            ty: pi.ty.clone(),
                            default: pi.default.borrow().clone(),
                            hooks: pi.hooks.clone(),
                            attrs: pi.attrs.clone(),
                            doc: pi.doc.clone(),
                            line: decl.line_start,
                        },
                        Some(t.name.clone()),
                    ));
                    prop_origins.insert(pn.clone(), t.id);
                    continue;
                };
                let (cflags_, cty, cdefault) = (cp.flags, cp.ty.clone(), cp.default.clone());
                let mask = acc::PPP_MASK | acc::STATIC | acc::READONLY;
                let mut compatible = cflags_ & mask == pi.flags & mask && cty == pi.ty;
                if compatible {
                    // the values are compared as `===`, in the composing
                    // class's scope (`zval_update_constant_ex`)
                    let scope = crate::class::class_by_id(id);
                    let mut eval = |e: &Option<CExpr>, has: bool, typed: bool| -> Option<Zval> {
                        match e {
                            // no default: an untyped property defaults to null
                            None => Some(if has || typed {
                                Zval::Undef
                            } else {
                                Zval::Null
                            }),
                            Some(CExpr::Lit(v)) => Some(v.clone()),
                            Some(e) => self.eval_const_expr(e, Some(&scope), Some(&scope)),
                        }
                    };
                    let a = eval(&pi.default.borrow(), pi.has_default, pi.ty.is_some());
                    let bv = eval(&cdefault, cdefault.is_some(), cty.is_some());
                    compatible = match (a, bv) {
                        (Some(a), Some(bv)) => super::ops::is_identical(self, &a, &bv),
                        _ => false,
                    };
                }
                if !compatible {
                    let first = prop_origins.get(pn).copied().unwrap_or(id);
                    let msg = format!(
                        "{} and {} define the same property (${}) in the composition of {}. However, the definition differs and is considered incompatible. Class was composed",
                        class_by_id(first).name.c_str(),
                        t.name.c_str(),
                        pn.c_str(),
                        name.c_str()
                    );
                    self.link_error(msg, decl);
                    return None;
                }
            }
        }
        for (pd, _from_trait) in own_props {
            let is_static = pd.flags & acc::STATIC != 0;
            let parent_info = b.props.get(&pd.name).cloned();
            let mut flags = pd.flags;
            let mut slot = 0u32;
            let mut reuse = false;
            if let Some(pi) = &parent_info {
                if pi.flags & (acc::PRIVATE | acc::CHANGED) != 0 {
                    flags |= acc::CHANGED;
                }
                if pi.flags & acc::PRIVATE == 0 {
                    if pi.is_static() != is_static {
                        self.link_error(
                            format!(
                                "Cannot redeclare {}{}::${} as {}{}::${}",
                                if pi.is_static() {
                                    "static "
                                } else {
                                    "non static "
                                },
                                class_by_id(pi.ce).name.c_str(),
                                pd.name.c_str(),
                                if is_static { "static " } else { "non static " },
                                name.c_str(),
                                pd.name.c_str()
                            ),
                            decl,
                        );
                        return None;
                    }
                    if pi.flags & acc::FINAL != 0 {
                        self.link_error(
                            format!(
                                "Cannot override final property {}::${}",
                                class_by_id(pi.ce).name.c_str(),
                                pd.name.c_str()
                            ),
                            decl,
                        );
                        return None;
                    }
                    if pi.is_readonly() != (flags & acc::READONLY != 0)
                        && pi.flags & acc::ABSTRACT == 0
                    {
                        self.link_error(
                            format!(
                                "Cannot redeclare {} property {}::${} as {} {}::${}",
                                if pi.is_readonly() {
                                    "readonly"
                                } else {
                                    "non-readonly"
                                },
                                class_by_id(pi.ce).name.c_str(),
                                pd.name.c_str(),
                                if flags & acc::READONLY != 0 {
                                    "readonly"
                                } else {
                                    "non-readonly"
                                },
                                name.c_str(),
                                pd.name.c_str()
                            ),
                            decl,
                        );
                        return None;
                    }
                    if vis_rank(flags) > vis_rank(pi.flags) {
                        self.link_error(
                            format!(
                                "Access level to {}::${} must be {} (as in class {}){}",
                                name.c_str(),
                                pd.name.c_str(),
                                super::objects::visibility_str(pi.flags),
                                class_by_id(pi.ce).name.c_str(),
                                if pi.flags & acc::PUBLIC != 0 {
                                    ""
                                } else {
                                    " or weaker"
                                }
                            ),
                            decl,
                        );
                        return None;
                    }
                    if let Some(e) = set_visibility_error(pi, flags, &name, &pd.name) {
                        self.link_error(e, decl);
                        return None;
                    }
                    if !is_static {
                        // a private property redeclared in a child gets its own
                        // slot; the parent's entry stays in the parent's table
                        // and both keep their declaring class' name
                        if flags & acc::PRIVATE == 0 {
                            slot = pi.slot;
                            reuse = true;
                        }
                    }
                }
            }
            // a hooked child without a default inherits the parent's slot
            // value, so it becomes backed too (`zend_verify_hooked_property`)
            if flags & acc::VIRTUAL != 0
                && pd.default.is_none()
                && parent_info.as_ref().is_some_and(|p| {
                    p.flags & (acc::PRIVATE | acc::CHANGED) == 0
                        && (p.has_default || !p.is_virtual())
                })
            {
                flags &= !acc::VIRTUAL;
            }
            // `zend_verify_hooked_property`: a default value gives the
            // property a slot, so a get-only hooked property still accepts
            // writes to it. The parent's slot only counts when the parent
            // itself was backed (otherwise VIRTUAL survives and the default
            // is rejected below).
            if flags & acc::VIRTUAL != 0 && pd.default.is_some() {
                // only a backed parent property hands its slot (and with it
                // the backing store) to the child; a backed parent makes the
                // child backed too, a virtual one leaves this default invalid
                let backed_parent = parent_info.as_ref().is_some_and(|p| {
                    p.flags & (acc::PRIVATE | acc::CHANGED) == 0 && !p.is_virtual()
                });
                if backed_parent {
                    flags &= !acc::VIRTUAL;
                } else {
                    self.link_error(
                        format!(
                            "Cannot specify default value for virtual hooked property {}::${}",
                            name.c_str(),
                            pd.name.c_str()
                        ),
                        decl,
                    );
                    return None;
                }
            }
            if is_static {
                // a fresh static cell (redeclaration separates from the parent)
                slot = b.statics.len() as u32;
                b.statics.push(Rc::new(RefCell::new(Zval::Undef)));
            } else if !reuse {
                slot = b.slots.len() as u32;
            }
            let mut hooks = rebind_hooks(&pd.hooks, id);
            // `inherit_property_hook` for each kind. A redeclared property
            // without a hook inherits the parent's; an override of a final
            // hook is rejected, and a satisfied `#[\Override]` is cleared.
            if let Some(pi) = &parent_info
                && pi.flags & (acc::PRIVATE | acc::CHANGED) == 0
            {
                for (i, hook) in hooks.iter_mut().enumerate() {
                    let parent_h = pi.hooks[i].clone();
                    if let Some(ch) = &*hook
                        && ch.flags & acc::OVERRIDE != 0
                        && prop_has_hook_op(pi, i)
                    {
                        let mut nf = (**ch).clone();
                        nf.flags &= !acc::OVERRIDE;
                        *hook = Some(FuncRef::new(nf));
                    }
                    let Some(ph) = parent_h else { continue };
                    let Some(ch) = hook.clone() else {
                        // `property_has_operation`: a backed property
                        // (not virtual, not readonly for `set`) always
                        // has the operation, so an inherited abstract
                        // hook is already implemented.
                        if ph.is_abstract() && property_has_operation(flags, i) {
                            continue;
                        }
                        // `zend_duplicate_function` keeps the parent's
                        // scope, so the abstract method is reported as
                        // `P::$prop::set`, not `C::$prop::set`
                        *hook = Some(ph);
                        continue;
                    };
                    if ph.flags & acc::PRIVATE != 0 {
                        let mut nf = (*ch).clone();
                        nf.flags |= acc::CHANGED;
                        *hook = Some(FuncRef::new(nf));
                        continue;
                    }
                    if ph.flags & acc::FINAL != 0 {
                        self.link_error(
                            format!(
                                "Cannot override final property hook {}::{}()",
                                crate::class::class_by_id(ph.scope.unwrap_or(pi.ce))
                                    .name
                                    .to_string_lossy(),
                                ph.name.c_str()
                            ),
                            decl,
                        );
                        return None;
                    }
                    // `inherit_property_hook` runs the full signature check
                    // on the child hook against the parent's
                    if !self.check_method_inheritance(
                        &ch, ch.scope, &ph, ph.scope, &name, decl, id, true,
                    ) {
                        return None;
                    }
                    let mut nf = (*ch).clone();
                    if ph.flags & (acc::PRIVATE | acc::CHANGED) != 0 {
                        nf.flags |= acc::CHANGED;
                    }
                    *hook = Some(FuncRef::new(nf));
                }
            }
            // `do_inherit_property` verifies the types only after the hooks
            // have been inherited, so a hook signature error wins
            if let Some(pi) = &parent_info
                && pi.flags & (acc::PRIVATE | acc::CHANGED) == 0
            {
                if !self.verify_property_type_compat(pi, &pd.ty, &name, &pd.name, decl, id) {
                    return None;
                }
                if !self.verify_property_set_type(pi, &hooks, &pd.ty, &name, &pd.name, decl, id) {
                    return None;
                }
            }
            // `zend_verify_property_hook_variance`: the declared set hook's
            // value parameter must accept the property type; a class it names
            // delays the check until the delayed autoloads have run
            if pd.hooks[1].is_some()
                && let (Some(pty), Some(sh)) = (&pd.ty, &hooks[1])
                && let Some(param_ty) = sh.params.first().and_then(|p| p.ty.clone())
            {
                let param_name = sh
                    .params
                    .first()
                    .map(|p| p.name.clone())
                    .unwrap_or_default();
                match crate::builtins::signature::covariant_check(
                    self,
                    pty,
                    Some(id),
                    &param_ty,
                    Some(id),
                ) {
                    crate::builtins::signature::Compat::Ok => {}
                    crate::builtins::signature::Compat::Unresolved => {
                        self.unresolved_variance.insert(id);
                        self.delayed_obligations.entry(id).or_default().push(
                            VarianceObligation::HookVariance {
                                prop_ty: pty.clone(),
                                param_ty,
                                class_name: name.clone(),
                                prop: pd.name.clone(),
                                param_name,
                            },
                        );
                    }
                    _ => {
                        // the compile-time check reports on the hook's line;
                        // a class that deferred to runtime linking reports on
                        // its DECLARE_CLASS line
                        self.error_at(
                            E::COMPILE_ERROR,
                            &format!(
                                "Type of parameter ${} of hook {}::${}::set must be compatible with property type",
                                param_name.c_str(),
                                name.c_str(),
                                pd.name.c_str()
                            ),
                            decl.filename.clone(),
                            if early { sh.line_start } else { decl.line_start },
                        );
                        return None;
                    }
                }
            }
            // `zend_verify_hooked_property`: a get hook returning by reference
            // on a backed property that also has a set hook is rejected
            if flags & acc::VIRTUAL == 0
                && hooks[0].as_ref().is_some_and(|g| g.returns_ref())
                && hooks[1].is_some()
            {
                self.link_error(
                    format!(
                        "Get hook of backed property {}::{} with set hook may not return by reference",
                        name.c_str(),
                        pd.name.c_str()
                    ),
                    decl,
                );
                return None;
            }
            // `zend_do_bind_traits`: a trait's hooks are re-bound to the
            // using class (so `self` inside them is the class, not the trait)
            for h in hooks.iter_mut().flatten() {
                if let Some(tid) = h.trait_scope {
                    let mut nf = (**h).clone();
                    nf.scope = Some(id);
                    nf.trait_scope = Some(tid);
                    *h = FuncRef::new(nf);
                } else if h
                    .scope
                    .is_some_and(|s| crate::class::class_by_id(s).flags & cflags::TRAIT != 0)
                {
                    let mut nf = (**h).clone();
                    nf.scope = Some(id);
                    *h = FuncRef::new(nf);
                }
            }
            let info = PropInfoRef::new(PropInfo {
                name: pd.name.clone(),
                flags,
                slot,
                ty: pd.ty.clone(),
                ce: id,
                has_default: pd.default.is_some(),
                default: RefCell::new(pd.default.clone()),
                hooks,
                attrs: pd.attrs.clone(),
                doc: pd.doc.clone(),
                origin: id,
            });
            if !is_static {
                if reuse {
                    b.slots[slot as usize] = info.clone();
                } else {
                    b.slots.push(info.clone());
                }
            }
            b.props.insert(pd.name.clone(), info);
        }
        // `zend_inheritance_check_override` for hooks: an `#[\Override]` that
        // inheritance did not satisfy has no matching parent hook (traits are
        // exempt, as their hooks are re-bound into the using class)
        for pi in b.props.values() {
            if decl.kind == php_ast::ClassKind::Trait || pi.ce != id {
                continue;
            }
            for h in pi.hooks.iter().flatten() {
                if h.flags & acc::OVERRIDE != 0 {
                    self.error_at(
                        super::E::COMPILE_ERROR,
                        &format!(
                            "{}::{}() has #[\\Override] attribute, but no matching parent method exists",
                            name.c_str(),
                            h.name.c_str()
                        ),
                        decl.filename.clone(),
                        h.line_start,
                    );
                    return None;
                }
            }
        }
        // `properties_info` is child-first (own props, then inherited ones);
        // an internal class declares its own props after inheriting
        if decl.flags & cflags::INTERNAL == 0 {
            b.props = own_first(b.props, |p: &PropInfoRef| p.ce == id);
        }

        // own constants (+ interface constants)
        for c in &decl.consts {
            if let Some(pc) = b.consts.get(&c.name) {
                if pc.flags & acc::FINAL != 0 {
                    self.link_error(
                        format!(
                            "{}::{} cannot override final constant {}::{}",
                            name.c_str(),
                            c.name.c_str(),
                            class_by_id(pc.ce).name.c_str(),
                            c.name.c_str()
                        ),
                        decl,
                    );
                    return None;
                }
                if vis_rank(c.flags) > vis_rank(pc.flags) {
                    self.link_error(
                        format!(
                            "Access level to {}::{} must be {} (as in {} {}){}",
                            name.c_str(),
                            c.name.c_str(),
                            super::objects::visibility_str(pc.flags),
                            kind_name(&class_by_id(pc.ce)),
                            class_by_id(pc.ce).name.c_str(),
                            if pc.flags & acc::PUBLIC != 0 {
                                ""
                            } else {
                                " or weaker"
                            }
                        ),
                        decl,
                    );
                    return None;
                }
                if let Some(parent_ty) = &pc.ty {
                    let compatible = c.ty.as_ref().is_some_and(|child_ty| {
                        crate::builtins::signature::covariant_check(
                            self,
                            child_ty,
                            Some(id),
                            parent_ty,
                            Some(pc.ce),
                        ) == crate::builtins::signature::Compat::Ok
                    });
                    if !compatible {
                        self.link_error(
                            format!(
                                "Type of {}::{} must be compatible with {}::{} of type {}",
                                name.c_str(),
                                c.name.c_str(),
                                class_by_id(pc.ce).name.c_str(),
                                c.name.c_str(),
                                parent_ty.to_string_plain()
                            ),
                            decl,
                        );
                        return None;
                    }
                }
            }
            // an override takes the declaration's slot, not the inherited one
            b.consts.shift_remove(&c.name);
            b.consts.insert(
                c.name.clone(),
                Rc::new(ClassConst {
                    name: c.name.clone(),
                    flags: c.flags,
                    value: RefCell::new(match &c.expr {
                        CExpr::Lit(v) => v.clone(),
                        _ => Zval::Undef,
                    }),
                    expr: if c.expr.is_lit() {
                        None
                    } else {
                        Some(c.expr.clone())
                    },
                    evaluating: Cell::new(false),
                    ce: id,
                    ty: c.ty.clone(),
                    attrs: c.attrs.clone(),
                    doc: c.doc.clone(),
                    origin: id,
                }),
            );
        }
        // enum cases
        for case in &decl.cases {
            b.consts.insert(
                case.name.clone(),
                Rc::new(ClassConst {
                    name: case.name.clone(),
                    flags: acc::PUBLIC | acc::CASE,
                    value: RefCell::new(Zval::Undef),
                    expr: case.value.clone(),
                    evaluating: Cell::new(false),
                    ce: id,
                    ty: None,
                    attrs: case.attrs.clone(),
                    doc: case.doc.clone(),
                    origin: id,
                }),
            );
        }
        // trait constants (`do_trait_constant_check`): an existing constant of
        // the same name must have the same visibility/finality, type and value
        for t in &traits {
            for (cn, c) in &t.consts {
                if let Some(existing) = b.consts.get(cn).cloned() {
                    if b.interfaces.iter().any(|i| i.id == existing.origin) {
                        // an interface constant is only a prototype; the
                        // trait's declaration is the implementation
                        continue;
                    }
                    // trait constant vs enum case (`do_trait_constant_check`)
                    if existing.flags & acc::CASE != 0 {
                        self.link_error(
                            format!(
                                "Cannot use trait {}, because {}::{} conflicts with enum case {}::{}",
                                t.name.c_str(),
                                t.name.c_str(),
                                cn.c_str(),
                                name.c_str(),
                                cn.c_str()
                            ),
                            decl,
                        );
                        return None;
                    }
                    // the trait's constant lands in the class before the
                    // parent is inherited, so an inherited final one then
                    // cannot be overridden (do_inherit_constant_check)
                    if existing.flags & acc::FINAL != 0
                        && existing.origin != id
                        && !traits.iter().any(|x| x.id == existing.origin)
                    {
                        let msg = format!(
                            "{}::{} cannot override final constant {}::{}",
                            name.c_str(),
                            cn.c_str(),
                            class_by_id(existing.origin).name.c_str(),
                            cn.c_str()
                        );
                        self.link_error(msg, decl);
                        return None;
                    }
                    let mask = acc::PPP_MASK | acc::FINAL;
                    let mut compatible = existing.flags & mask == c.flags & mask
                        && existing.ty.is_some() == c.ty.is_some()
                        && existing.ty == c.ty;
                    if compatible {
                        let scope = crate::class::class_by_id(id);
                        let a = match &c.expr {
                            Some(e) => self.eval_const_expr(e, Some(&scope), Some(&scope)),
                            None => Some(c.value.borrow().clone()),
                        };
                        let bv = match &existing.expr {
                            Some(e) => self.eval_const_expr(e, Some(&scope), Some(&scope)),
                            None => Some(existing.value.borrow().clone()),
                        };
                        compatible = match (a, bv) {
                            (Some(a), Some(bv)) => super::ops::is_identical(self, &a, &bv),
                            _ => false,
                        };
                    }
                    if !compatible {
                        let msg = format!(
                            "{} and {} define the same constant ({}) in the composition of {}. However, the definition differs and is considered incompatible. Class was composed",
                            class_by_id(existing.origin).name.c_str(),
                            t.name.c_str(),
                            cn.c_str(),
                            name.c_str()
                        );
                        self.link_error(msg, decl);
                        return None;
                    }
                    continue;
                }
                let mut nc = ClassConst {
                    name: c.name.clone(),
                    flags: c.flags,
                    value: RefCell::new(c.value.borrow().clone()),
                    expr: c.expr.clone(),
                    evaluating: Cell::new(false),
                    ce: id,
                    ty: c.ty.clone(),
                    attrs: c.attrs.clone(),
                    doc: c.doc.clone(),
                    origin: c.origin,
                };
                nc.ce = id;
                b.consts.insert(cn.clone(), Rc::new(nc));
            }
        }

        // trait methods (before own methods so own methods win)
        let mut trait_methods: IndexMap<ZStr, FuncRef> = IndexMap::default();
        if !traits.is_empty() {
            {
                let m = self.collect_trait_methods(decl, &traits, id)?;
                trait_methods = m
            }
        }

        // own methods
        let mut own: IndexMap<ZStr, FuncRef> = IndexMap::default();
        for m in &decl.methods {
            let mut f = (**m).clone();
            f.scope = Some(id);
            own.insert(m.name.to_ascii_lowercase(), FuncRef::new(f));
        }
        // A trait's abstract method is a requirement: the method that ends up
        // in the class must satisfy it (`zend_add_trait_method`). This runs
        // before the parent is merged in, so an inherited method must satisfy
        // the requirement as well (gh14009_002).
        {
            for (ti, t) in traits.iter().enumerate() {
                for (lc, tm) in &t.methods {
                    if !tm.is_abstract() || exclude_tables[ti].contains(lc) {
                        continue;
                    }
                    // the merged method (own, a used trait's concrete copy, or
                    // inherited) must satisfy the requirement; `self` in the
                    // trait's signature resolves to the using class
                    // (`fixup_trait_scope`)
                    let existing = [own.get(lc), trait_methods.get(lc), b.methods.get(lc)]
                        .into_iter()
                        .flatten()
                        .find(|f| !f.is_abstract())
                        .cloned();
                    let Some(existing) = existing else { continue };
                    if !self.check_method_inheritance(
                        &existing,
                        existing.scope,
                        tm,
                        Some(id),
                        &name,
                        decl,
                        id,
                        false,
                    ) {
                        return None;
                    }
                }
            }
        }
        for (lc, f) in trait_methods {
            if own.contains_key(&lc) {
                continue;
            }
            own.insert(lc, f);
        }
        // inheritance checks + merge
        for (lc, f) in own {
            if let Some(pf) = b.methods.get(&lc).cloned() {
                // the trait's abstract declaration is a requirement, already
                // checked above against the inherited method; the inherited
                // method stays and the abstract never reaches the class
                // (zend_inheritance.c:2384)
                if f.is_abstract() && f.trait_scope.is_some() && !pf.is_abstract() {
                    continue;
                }
                if !self.check_method_inheritance(&f, f.scope, &pf, pf.scope, &name, decl, id, true)
                {
                    return None;
                }
                // a method shadowing an inherited private one: remember the
                // parent's private so calls from the parent's scope still use it
                if pf.flags & acc::PRIVATE != 0 && pf.scope.is_some_and(|s| s != id) {
                    let mut f2 = (*f).clone();
                    f2.flags |= acc::CHANGED;
                    // an override takes its declaration slot, not the inherited one
                    b.methods.shift_remove(&lc);
                    b.methods.insert(lc, FuncRef::new(f2));
                    continue;
                }
            }
            b.methods.shift_remove(&lc);
            b.methods.insert(lc, f);
        }

        // User classes with no interface declarations take the same reverse
        // inheritance path. Otherwise zend_do_implement_interfaces copies
        // the parent's resolved list in its existing order.
        if decl.flags & cflags::INTERNAL == 0 && ifaces.is_empty() {
            b.interfaces.reverse();
        }

        // a class with its own `__toString` implements Stringable: appended at
        // compile time for user classes (`add_stringable_interface`), inserted
        // first for internal ones (`do_register_internal_class`). `ce->__tostring`
        // is filled by method binding, so a `__toString` imported from a trait
        // counts here too (zend_inheritance.c:3739).
        let own_tostring = b.methods.contains_key("__tostring".as_bytes());
        if own_tostring
            && decl.kind != php_ast::ClassKind::Trait
            && !name.eq_ignore_ascii_case(b"Stringable")
            && let Some(si) = self.find_class(b"Stringable")
        {
            if decl.flags & cflags::INTERNAL != 0 {
                if !b.interfaces.iter().any(|y| y.id == si.id) {
                    b.interfaces.insert(0, si.clone());
                }
            } else if !b.interfaces.iter().any(|y| y.id == si.id) {
                b.interfaces.push(si.clone());
            }
        }

        // `zend_do_implement_interfaces`: declared interfaces first (parent
        // interfaces were copied above), then each one's ancestors in reverse
        for ic in &ifaces {
            if !b.interfaces.iter().any(|y| y.id == ic.id) {
                b.interfaces.push(ic.clone());
            }
        }
        for ic in &ifaces {
            for x in ic.interfaces.iter().rev() {
                if !b.interfaces.iter().any(|y| y.id == x.id) {
                    b.interfaces.push(x.clone());
                }
            }
        }
        // `zend_implement_iterator` / `zend_implement_aggregate`: a class
        // (or enum) cannot implement both; interfaces may extend both
        if matches!(
            decl.kind,
            php_ast::ClassKind::Class | php_ast::ClassKind::Enum
        ) && let (Some(it), Some(agg)) = (
            self.find_class(b"Iterator"),
            self.find_class(b"IteratorAggregate"),
        ) && b.interfaces.iter().any(|y| y.id == it.id)
            && b.interfaces.iter().any(|y| y.id == agg.id)
        {
            self.link_error(
                format!(
                    "Class {} cannot implement both Iterator and IteratorAggregate at the same time",
                    name.c_str()
                ),
                decl,
            );
            return None;
        }
        for ic in &ifaces {
            for (cn, c) in &ic.consts {
                match b.consts.get(cn) {
                    None => {
                        b.consts.insert(cn.clone(), c.clone());
                    }
                    Some(existing) => {
                        if existing.ce != c.ce && c.flags & acc::FINAL != 0 && existing.ce == id {
                            self.link_error(
                                format!(
                                    "{}::{} cannot override final constant {}::{}",
                                    name.c_str(),
                                    cn.c_str(),
                                    class_by_id(c.ce).name.c_str(),
                                    cn.c_str()
                                ),
                                decl,
                            );
                            return None;
                        }
                        // `do_inherit_constant_check`: two foreign constants
                        // of the same name are ambiguous
                        if existing.ce != c.ce && existing.ce != id {
                            self.link_error(
                                format!(
                                    "{} {} inherits both {}::{} and {}::{}, which is ambiguous",
                                    match decl.kind {
                                        php_ast::ClassKind::Interface => "Interface",
                                        php_ast::ClassKind::Enum => "Enum",
                                        php_ast::ClassKind::Trait => "Trait",
                                        php_ast::ClassKind::Class => "Class",
                                    },
                                    name.c_str(),
                                    class_by_id(existing.ce).name.c_str(),
                                    cn.c_str(),
                                    class_by_id(c.ce).name.c_str(),
                                    cn.c_str()
                                ),
                                decl,
                            );
                            return None;
                        }
                        // `do_inherit_constant_check`: an own constant may
                        // not be more restrictive than the interface's
                        if existing.ce == id && vis_rank(existing.flags) > vis_rank(c.flags) {
                            self.link_error(
                                format!(
                                    "Access level to {}::{} must be {} (as in {} {}){}",
                                    name.c_str(),
                                    cn.c_str(),
                                    super::objects::visibility_str(c.flags),
                                    kind_name(&class_by_id(c.ce)),
                                    class_by_id(c.ce).name.c_str(),
                                    if c.flags & acc::PUBLIC != 0 {
                                        ""
                                    } else {
                                        " or weaker"
                                    }
                                ),
                                decl,
                            );
                            return None;
                        }
                        if existing.ce == id
                            && let Some(parent_ty) = &c.ty
                        {
                            let compatible = existing.ty.as_ref().is_some_and(|child_ty| {
                                crate::builtins::signature::covariant_check(
                                    self,
                                    child_ty,
                                    Some(id),
                                    parent_ty,
                                    Some(c.ce),
                                ) == crate::builtins::signature::Compat::Ok
                            });
                            if !compatible {
                                self.link_error(
                                    format!(
                                        "Type of {}::{} must be compatible with {}::{} of type {}",
                                        name.c_str(),
                                        cn.c_str(),
                                        class_by_id(c.ce).name.c_str(),
                                        cn.c_str(),
                                        parent_ty.to_string_plain()
                                    ),
                                    decl,
                                );
                                return None;
                            }
                        }
                    }
                }
            }
            for (lc, f) in &ic.methods {
                match b.methods.get(lc).cloned() {
                    None => {
                        b.methods.insert(lc.clone(), f.clone());
                    }
                    Some(existing) => {
                        if !self.check_method_inheritance(
                            &existing,
                            existing.scope,
                            f,
                            f.scope,
                            &name,
                            decl,
                            id,
                            true,
                        ) {
                            return None;
                        }
                    }
                }
            }
            // `do_inherit_property` for the interface's own properties (a
            // class that declares the property already went through the
            // parent/redeclaration path above)
            let own: Vec<PropInfoRef> = ic
                .props
                .values()
                .filter(|p| p.ce == ic.id)
                .cloned()
                .collect();
            for pi in own {
                if pi.is_static() {
                    continue;
                }
                match b.props.get(&pi.name).cloned() {
                    None => {
                        b.props.insert(pi.name.clone(), pi.clone());
                        b.slots.push(pi);
                    }
                    Some(child) => {
                        if child.ce != id {
                            continue;
                        }
                        // `do_inherit_property` against an interface's own
                        // property: hooks inherit first, then the types are
                        // checked
                        if pi.flags & acc::FINAL != 0 {
                            self.link_error(
                                format!(
                                    "Cannot override final property {}::${}",
                                    class_by_id(pi.ce).name.c_str(),
                                    pi.name.c_str()
                                ),
                                decl,
                            );
                            return None;
                        }
                        if child.is_static() != pi.is_static() {
                            self.link_error(
                                format!(
                                    "Cannot redeclare {}{}::${} as {}{}::${}",
                                    if pi.is_static() {
                                        "static "
                                    } else {
                                        "non static "
                                    },
                                    class_by_id(pi.ce).name.c_str(),
                                    pi.name.c_str(),
                                    if child.is_static() {
                                        "static "
                                    } else {
                                        "non static "
                                    },
                                    name.c_str(),
                                    pi.name.c_str()
                                ),
                                decl,
                            );
                            return None;
                        }
                        // `do_inherit_property`'s set-visibility check
                        if let Some(e) = set_visibility_error(&pi, child.flags, &name, &child.name)
                        {
                            self.link_error(e, decl);
                            return None;
                        }
                        // `inherit_property_hook`: the child property provides
                        // the hook unless a backed property already does
                        let mut ch = (*child).clone();
                        for i in 0..2 {
                            let Some(ph) = pi.hooks[i].clone() else {
                                continue;
                            };
                            match ch.hooks[i].clone() {
                                None => {
                                    if ph.is_abstract() && prop_has_hook_op(&ch, i) {
                                        continue;
                                    }
                                    let mut nf = (*ph).clone();
                                    nf.scope = Some(id);
                                    ch.hooks[i] = Some(FuncRef::new(nf));
                                }
                                Some(cch) => {
                                    if ph.flags & acc::FINAL != 0 {
                                        self.link_error(
                                            format!(
                                                "Cannot override final property hook {}::{}()",
                                                class_by_id(ph.scope.unwrap_or(pi.ce))
                                                    .name
                                                    .to_string_lossy(),
                                                ph.name.c_str()
                                            ),
                                            decl,
                                        );
                                        return None;
                                    }
                                    let mut cf = (*cch).clone();
                                    if cf.flags & acc::OVERRIDE != 0 && prop_has_hook_op(&pi, i) {
                                        cf.flags &= !acc::OVERRIDE;
                                    }
                                    let cf = FuncRef::new(cf);
                                    if !self.check_method_inheritance(
                                        &cf, cf.scope, &ph, ph.scope, &name, decl, id, true,
                                    ) {
                                        return None;
                                    }
                                    ch.hooks[i] = Some(cf);
                                }
                            }
                        }
                        if !self.verify_property_type_compat(
                            &pi,
                            &child.ty,
                            &name,
                            &child.name,
                            decl,
                            id,
                        ) {
                            return None;
                        }
                        if !self.verify_property_set_type(
                            &pi,
                            &ch.hooks,
                            &child.ty,
                            &name,
                            &child.name,
                            decl,
                            id,
                        ) {
                            return None;
                        }
                        let nf = PropInfoRef::new(ch);
                        let slot = nf.slot as usize;
                        b.props.insert(pi.name.clone(), nf.clone());
                        if slot < b.slots.len() {
                            b.slots[slot] = nf;
                        }
                    }
                }
            }
        }

        // enum builtin methods; `zend_register_internal_enum` registers them
        // before the interfaces are implemented, so they come first
        if decl.kind == php_ast::ClassKind::Enum {
            if !crate::builtins::enums::add_enum_methods(
                self,
                &mut b.methods,
                id,
                decl.enum_backing != 0,
                decl,
            ) {
                return None;
            }
            if decl.flags & cflags::INTERNAL != 0 {
                for n in ["cases", "from", "tryfrom"] {
                    let k = ZStr::from(n);
                    if let Some(f) = b.methods.shift_remove(&k) {
                        b.methods.insert(k, f);
                    }
                }
            }
        }

        // `zend_verify_abstract_class`. An explicitly abstract class only
        // checks private abstract methods: the others were requirements on the
        // trait, and a subclass may satisfy them even when they are private
        // (abstract_method_6). Abstract methods the class declared itself
        // already fail in the compiler ("declares abstract method"), so only
        // required ones (scope still pointing at the trait) reach this point.
        if decl.kind == php_ast::ClassKind::Class {
            let is_explicit_abstract = flags & cflags::ABSTRACT != 0;
            let mut abstract_methods: Vec<FuncRef> = b
                .methods
                .values()
                .filter(|m| {
                    m.is_abstract() && (!is_explicit_abstract || m.flags & acc::PRIVATE != 0)
                })
                .cloned()
                .collect();
            // `zend_verify_abstract_class`: only an explicitely abstract
            // class skips the property walk (`!is_explicit_abstract` guards it)
            if !is_explicit_abstract {
                for pi in b.props.values() {
                    for h in pi.hooks.iter().flatten() {
                        if h.is_abstract() {
                            let mut nf = (**h).clone();
                            if nf.scope.is_some_and(|s| {
                                crate::class::class_by_id(s).flags & cflags::TRAIT != 0
                            }) {
                                nf.scope = Some(id);
                            }
                            abstract_methods.push(FuncRef::new(nf));
                        }
                    }
                }
            }
            if !abstract_methods.is_empty() {
                let n = abstract_methods.len();
                let names: Vec<String> = abstract_methods
                    .iter()
                    .take(3)
                    .map(|m| super::errors::func_display_name(m))
                    .collect();
                let mut list = names.join(", ");
                if n > 3 {
                    list.push_str(", ...");
                }
                let plural = if n == 1 { "" } else { "s" };
                // zend_verify_abstract_class: an anonymous class or enum can
                // never be abstract; the name is printed as a C string, which
                // cuts the anon suffix at its NUL
                let can_be_abstract = decl.kind != php_ast::ClassKind::Enum && !name.contains(&0);
                let msg = if !is_explicit_abstract && can_be_abstract {
                    format!(
                        "Class {} contains {n} abstract method{plural} and must therefore be declared abstract or implement the remaining method{plural} ({list})",
                        name.c_str()
                    )
                } else {
                    format!(
                        "Class {} must implement {n} abstract method{plural} ({list})",
                        name.c_str()
                    )
                };
                self.link_error(msg, decl);
                return None;
            }
        }
        if decl.kind == php_ast::ClassKind::Enum && b.methods.values().any(|m| m.is_abstract()) {
            let abstract_methods: Vec<String> = b
                .methods
                .values()
                .filter(|m| m.is_abstract())
                .map(|m| super::errors::func_display_name(m))
                .collect();
            let n = abstract_methods.len();
            self.link_error(
                format!(
                    "Enum {} must implement {n} abstract method{} ({})",
                    name.c_str(),
                    if n == 1 { "" } else { "s" },
                    abstract_methods.join(", ")
                ),
                decl,
            );
            return None;
        }
        // `zend_implement_traversable`: must also implement Iterator or
        // IteratorAggregate (E_CORE_ERROR reports Unknown on line 0)
        if decl.kind != php_ast::ClassKind::Interface
            && flags & cflags::ABSTRACT == 0
            && b.interfaces
                .iter()
                .any(|i| i.lcname.as_bytes() == b"traversable")
            && !b
                .interfaces
                .iter()
                .any(|i| matches!(i.lcname.as_bytes(), b"iterator" | b"iteratoraggregate"))
        {
            let msg = format!(
                "{} {} must implement interface Traversable as part of either Iterator or IteratorAggregate",
                match decl.kind {
                    php_ast::ClassKind::Enum => "Enum",
                    php_ast::ClassKind::Trait => "Trait",
                    _ => "Class",
                },
                name.c_str()
            );
            self.error_at(E::CORE_ERROR, &msg, ZStr::from("Unknown"), 0);
            return None;
        }
        if (decl.kind == php_ast::ClassKind::Interface || decl.kind == php_ast::ClassKind::Trait)
            && b.methods.values().any(|m| m.is_abstract())
        {
            flags |= cflags::IMPLICIT_ABSTRACT;
        }

        // ZEND_ACC_NOT_SERIALIZABLE covers internal declarations, anonymous
        // classes, and descendants of classes with this flag.
        let lc_name = name.to_ascii_lowercase();
        if decl.flags & cflags::ANON != 0
            || parent
                .as_ref()
                .is_some_and(|p| p.flags & cflags::NOT_SERIALIZABLE != 0)
            || (decl.flags & cflags::INTERNAL != 0
                && self
                    .extension_registry()
                    .class_definition(&lc_name)
                    .is_none()
                && crate::builtins::declarations::is_not_serializable(&lc_name))
        {
            flags |= cflags::NOT_SERIALIZABLE;
        }
        // `@strict-properties`: dynamic properties throw (vm/objects.rs)
        if decl.flags & cflags::INTERNAL != 0
            && self
                .extension_registry()
                .class_definition(&lc_name)
                .is_none()
            && crate::builtins::declarations::is_strict_properties(&lc_name)
        {
            flags |= cflags::NO_DYNAMIC_PROPERTIES;
        }
        // Zend's function_table / constants_table are child-first: inherited
        // entries are appended after the class's own. An internal class
        // declares its constants after `zend_do_inheritance`, so its inherited
        // entries keep the earlier slot instead.
        b.methods = own_first(b.methods, |f: &FuncRef| f.scope == Some(id));
        if decl.flags & cflags::INTERNAL == 0 {
            b.consts = own_first(b.consts, |c: &Rc<ClassConst>| c.ce == id);
        }
        if decl.kind != php_ast::ClassKind::Trait
            && !self.check_override(decl, &name, id, parent.as_ref(), &traits, &b)
        {
            return None;
        }
        let magic = build_magic(&b.methods);
        let n_slots = b.slots.len();
        let builtin = own_builtin.or(match &parent {
            Some(p) => p.builtin,
            None => None,
        });
        let builtin = builtin.or_else(|| {
            ifaces
                .iter()
                .find_map(|i| i.builtin.filter(|b| b.inherit_to_implementors))
        });
        // `as` aliases, as `getTraitAliases` reports them: alias => Trait::method
        let mut trait_aliases: Vec<(ZStr, ZStr)> = Vec::new();
        for r in &decl.trait_rules {
            if let TraitRule::Alias {
                trait_name,
                method,
                alias: Some(alias),
                ..
            } = r
            {
                let owner = match trait_name {
                    Some(tn) => Some(tn.clone()),
                    // no trait named: the first used trait declaring the method
                    None => traits
                        .iter()
                        .find(|t| {
                            t.methods
                                .contains_key(method.to_ascii_lowercase().as_bytes())
                        })
                        .map(|t| t.name.clone()),
                };
                if let Some(owner) = owner {
                    trait_aliases.push((
                        alias.clone(),
                        [owner.as_bytes(), b"::", method.as_bytes()].concat().into(),
                    ));
                }
            }
        }
        let ce = ClassEntry::shared(ClassEntryData {
            id,
            name: name.clone(),
            lcname: name.to_ascii_lowercase(),
            flags,
            parent: parent.clone(),
            pending_parent: None,
            interfaces: b.interfaces,
            extra_interface_names: decl
                .interfaces
                .iter()
                .zip(&ifaces)
                .filter(|(name, interface)| !name.eq_ignore_ascii_case(&interface.lcname))
                .map(|(name, _)| name.clone())
                .collect(),
            traits,
            trait_aliases,
            consts: b.consts,
            props: b.props,
            slots: b.slots,
            defaults: RefCell::new(vec![Zval::Undef; n_slots]),
            defaults_ready: Cell::new(false),
            statics: b.statics,
            statics_ready: Cell::new(false),
            methods: b.methods,
            magic,
            enum_backing: decl.enum_backing,
            attrs: decl.attrs.clone(),
            doc: decl.doc.clone(),
            filename: if flags & cflags::INTERNAL != 0 {
                None
            } else {
                Some(decl.filename.clone())
            },
            line_start: if flags & cflags::INTERNAL != 0 {
                0
            } else {
                decl.line_start
            },
            line_end: if flags & cflags::INTERNAL != 0 {
                0
            } else {
                decl.line_end
            },
            builtin,
            has_internal_handlers: flags & cflags::INTERNAL != 0
                || builtin.is_some()
                || parent
                    .as_ref()
                    .is_some_and(|class| class.has_internal_handlers),
            enum_cases: RefCell::new(IndexMap::default()),
            backed_ok: Cell::new(false),
        });
        let _ = b.defaults_n;
        register_class(ce.clone());
        self.linking.remove(&name.to_ascii_lowercase());
        if let Some(bc) = builtin
            && let Some(on_inherit) = bc.on_inherit
        {
            on_inherit(self, &ce);
        }
        // interface_gets_implemented hooks (e.g. Stringable auto-impl is compile-time)
        if decl.flags & cflags::INTERNAL == 0
            && matches!(
                decl.kind,
                php_ast::ClassKind::Class | php_ast::ClassKind::Enum
            )
            && flags & cflags::ABSTRACT == 0
            && (ce.magic.serialize.is_none() || ce.magic.unserialize.is_none())
            && crate::builtins::serialize::is_serializable_impl(&ce)
        {
            self.error_at(
                super::E::DEPRECATED,
                &format!(
                    "{} implements the Serializable interface, which is deprecated. Implement __serialize() and __unserialize() instead (or in addition, if support for old PHP versions is necessary)",
                    ce.name.c_str()
                ),
                decl.filename.clone(),
                decl.line_start,
            );
        }
        // `zend_verify_enum` after traits/interfaces are bound
        if decl.kind == php_ast::ClassKind::Enum && !self.verify_enum(&ce, decl) {
            return None;
        }
        if self.fpm_fast_cache
            && let Some(dref) = decl_ref
            && decl.flags & (cflags::ANON | cflags::INTERNAL) == 0
            && own_builtin.is_none()
            && !builtin.is_some_and(|bc| bc.on_inherit.is_some())
            && !self.unresolved_variance.contains(&id)
            && !self.delayed_obligations.contains_key(&id)
            && !(matches!(
                decl.kind,
                php_ast::ClassKind::Class | php_ast::ClassKind::Enum
            ) && flags & cflags::ABSTRACT == 0
                && (ce.magic.serialize.is_none() || ce.magic.unserialize.is_none())
                && crate::builtins::serialize::is_serializable_impl(&ce))
        {
            crate::compiled_cache::store_linked_class(
                dref,
                &ce,
                parent.as_ref(),
                &ifaces,
                &ce.traits,
            );
        }
        Some(ce)
    }

    /// `zend_verify_enum`: properties, forbidden magic methods, Serializable.
    fn verify_enum(&mut self, ce: &Rc<ClassEntry>, decl: &ClassDecl) -> bool {
        let cn = ce.name.c_str();
        for (pn, pi) in &ce.props {
            if pn.as_bytes() == b"name" {
                continue;
            }
            if ce.enum_backing != 0 && pn.as_bytes() == b"value" {
                continue;
            }
            // a property that originated on this enum as name/value is fine;
            // everything else (including trait props) is rejected
            let _ = pi;
            self.link_error(format!("Enum {cn} cannot include properties"), decl);
            return false;
        }
        const FORBIDDEN: &[&[u8]] = &[
            b"__construct",
            b"__destruct",
            b"__clone",
            b"__get",
            b"__set",
            b"__unset",
            b"__isset",
            b"__tostring",
            b"__debuginfo",
            b"__serialize",
            b"__unserialize",
            b"__sleep",
            b"__wakeup",
            b"__set_state",
        ];
        for name in FORBIDDEN {
            if let Some(f) = ce.methods.get(*name) {
                // only reject methods that are present after trait composition;
                // compile already rejected those declared on the enum itself,
                // so anything still here came via a trait (or slipped through)
                let shown = f.name.c_str();
                self.link_error(
                    format!("Enum {cn} cannot include magic method {shown}"),
                    decl,
                );
                return false;
            }
        }
        if crate::builtins::serialize::is_serializable_impl(ce) {
            self.link_error(
                format!("Enum {cn} cannot implement the Serializable interface"),
                decl,
            );
            return false;
        }
        true
    }

    /// `zend_inheritance_check_override`: an `#[\Override]` member must
    /// override or implement something. Zend clears ZEND_ACC_OVERRIDE while
    /// inheriting; here the same matches are looked up after the fact.
    fn check_override(
        &mut self,
        decl: &ClassDecl,
        name: &ZStr,
        id: u32,
        parent: Option<&Rc<ClassEntry>>,
        traits: &[Rc<ClassEntry>],
        b: &Builder,
    ) -> bool {
        let cname = name.c_str();
        for (lc, f) in &b.methods {
            if f.flags & acc::OVERRIDE == 0 || f.scope != Some(id) {
                continue;
            }
            // `do_inheritance_check_on_method` returns before the reset for a
            // private parent and for a constructor without an abstract prototype
            let from_parent = parent.and_then(|p| p.methods.get(lc)).is_some_and(|pf| {
                if pf.flags & acc::CTOR != 0 {
                    let mut c = parent.cloned();
                    while let Some(p) = c {
                        if p.methods.get(lc).is_some_and(|m| m.is_abstract()) {
                            return true;
                        }
                        c = p.parent.clone();
                    }
                    return b.interfaces.iter().any(|i| i.methods.contains_key(lc));
                }
                pf.flags & acc::PRIVATE == 0 || pf.is_abstract()
            });
            let from_iface = b.interfaces.iter().any(|i| i.methods.contains_key(lc));
            // a trait's abstract declaration checked against this method
            let from_trait = traits.iter().any(|t| {
                t.methods
                    .get(lc)
                    .is_some_and(|m| m.is_abstract() && f.trait_scope != Some(t.id))
            });
            if !(from_parent || from_iface || from_trait) {
                let file = f
                    .op_array()
                    .map(|o| o.filename.clone())
                    .unwrap_or(decl.filename.clone());
                self.error_at(
                    E::COMPILE_ERROR,
                    &format!(
                        "{cname}::{}() has #[\\Override] attribute, but no matching parent method exists",
                        f.name.c_str()
                    ),
                    file,
                    f.line_start,
                );
                return false;
            }
        }
        // `property_has_operation`
        let has_op = |p: &PropInfo, kind: usize| {
            p.flags & acc::VIRTUAL == 0 && (kind == 0 || p.flags & acc::READONLY == 0)
                || p.hooks[kind].is_some()
        };
        for (pn, p) in &b.props {
            if p.ce != id {
                continue;
            }
            let inherited: Vec<&PropInfoRef> = parent
                .and_then(|x| x.props.get(pn))
                .filter(|pp| pp.flags & acc::PRIVATE == 0)
                .into_iter()
                .chain(b.interfaces.iter().filter_map(|i| i.props.get(pn)))
                .collect();
            if p.flags & acc::OVERRIDE != 0 && inherited.is_empty() {
                self.link_error(
                    format!(
                        "{cname}::${} has #[\\Override] attribute, but no matching parent property exists",
                        pn.c_str()
                    ),
                    decl,
                );
                return false;
            }
            for (kind, h) in p.hooks.iter().enumerate() {
                let Some(h) = h else { continue };
                if h.flags & acc::OVERRIDE != 0 && !inherited.iter().any(|pp| has_op(pp, kind)) {
                    let file = h
                        .op_array()
                        .map(|o| o.filename.clone())
                        .unwrap_or(decl.filename.clone());
                    self.error_at(
                        E::COMPILE_ERROR,
                        &format!(
                            "{cname}::{}() has #[\\Override] attribute, but no matching parent method exists",
                            h.name.c_str()
                        ),
                        file,
                        h.line_start,
                    );
                    return false;
                }
            }
        }
        true
    }

    /// Trait method collection with precedence/alias rules.
    fn collect_trait_methods(
        &mut self,
        decl: &ClassDecl,
        traits: &[Rc<ClassEntry>],
        id: u32,
    ) -> Option<IndexMap<ZStr, FuncRef>> {
        let mut out: IndexMap<ZStr, FuncRef> = IndexMap::default();
        // exclusions from insteadof
        let mut excluded: Vec<(u32, ZStr)> = Vec::new();
        for r in &decl.trait_rules {
            if let TraitRule::Precedence {
                trait_name,
                method,
                instead_of,
                ..
            } = r
            {
                let Some(t) = self.find_class(trait_name) else {
                    self.link_error(format!("Could not find trait {}", trait_name.c_str()), decl);
                    return None;
                };
                if !t.is_trait() {
                    self.link_error(
                        format!("Class {} is not a trait, Only traits may be used in 'as' and 'insteadof' statements", t.name.c_str()),
                        decl,
                    );
                    return None;
                }
                if !traits.iter().any(|x| x.id == t.id) {
                    self.link_error(
                        format!(
                            "Required Trait {} wasn't added to {}",
                            t.name.c_str(),
                            decl.name.c_str()
                        ),
                        decl,
                    );
                    return None;
                }
                for io in instead_of {
                    let Some(x) = self.find_class(io) else {
                        self.link_error(format!("Could not find trait {}", io.c_str()), decl);
                        return None;
                    };
                    if !traits.iter().any(|y| y.id == x.id) {
                        self.link_error(
                            format!(
                                "Required Trait {} wasn't added to {}",
                                x.name.c_str(),
                                decl.name.c_str()
                            ),
                            decl,
                        );
                        return None;
                    }
                    excluded.push((x.id, method.to_ascii_lowercase()));
                }
            }
        }
        let own_lc: Vec<ZStr> = decl
            .methods
            .iter()
            .map(|m| m.name.to_ascii_lowercase())
            .collect();
        for t in traits {
            for (lc, f) in &t.methods {
                if f.scope != Some(t.id)
                    && f.trait_scope != Some(t.id)
                    && !f.scope.is_some_and(|s| class_by_id(s).is_trait())
                {
                    // methods the trait itself got from other traits are included
                }
                // aliases for this method
                for r in &decl.trait_rules {
                    if let TraitRule::Alias {
                        trait_name,
                        method,
                        flags,
                        alias,
                        ..
                    } = r
                    {
                        let applies = method.eq_ignore_ascii_case(&f.name)
                            && match trait_name {
                                Some(tn) => tn.eq_ignore_ascii_case(&t.name),
                                None => true,
                            };
                        if !applies {
                            continue;
                        }
                        if let Some(al) = alias {
                            let alc = al.to_ascii_lowercase();
                            if own_lc.contains(&alc) {
                                continue;
                            }
                            let mut nf = (**f).clone();
                            nf.name = al.clone();
                            nf.scope = Some(id);
                            nf.trait_scope = Some(t.id);
                            nf.flags |= acc::TRAIT_CLONE;
                            // `zend_add_magic_method`: an alias named
                            // `__construct` takes the constructor slot
                            if al.eq_ignore_ascii_case(b"__construct") {
                                nf.flags |= acc::CTOR;
                            }
                            nf.statics = Default::default();
                            if flags & acc::PPP_MASK != 0 {
                                nf.flags = (nf.flags & !acc::PPP_MASK) | (flags & acc::PPP_MASK);
                            }
                            if flags & acc::FINAL != 0 {
                                nf.flags |= acc::FINAL;
                            }
                            // `zend_traits_check_private_final_inheritance`
                            if nf.flags & acc::FINAL != 0
                                && nf.flags & acc::PPP_MASK == acc::PRIVATE
                                && f.flags & acc::FINAL == 0
                                && !al.eq_ignore_ascii_case(b"__construct")
                            {
                                let msg = "Private methods cannot be final as they are never overridden by other classes";
                                let file = decl.filename.clone();
                                self.error_at(E::COMPILE_WARNING, msg, file, decl.line_start);
                            }
                            if let Some(existing) = out.get(&alc)
                                && existing.trait_scope != Some(t.id)
                                && !existing.is_abstract()
                            {
                                let et = existing
                                    .trait_scope
                                    .map(|x| class_by_id(x).name.c_str())
                                    .unwrap_or_default();
                                self.link_error(
                                        format!(
                                            "Trait method {}::{} has not been applied as {}::{}, because of collision with {}::{}",
                                            t.name.c_str(),
                                            f.name.c_str(),
                                            decl.name.c_str(),
                                            al.c_str(),
                                            et,
                                            al.c_str()
                                        ),
                                        decl,
                                    );
                                return None;
                            }
                            out.insert(alc, FuncRef::new(nf));
                        }
                    }
                }
                if excluded.iter().any(|(tid, m)| *tid == t.id && *m == *lc) {
                    continue;
                }
                if own_lc.contains(lc) {
                    continue;
                }
                let mut nf = (**f).clone();
                nf.scope = Some(id);
                nf.trait_scope = Some(f.trait_scope.unwrap_or(t.id));
                nf.flags |= acc::TRAIT_CLONE;
                nf.statics = Default::default();
                // visibility-only aliases (`m as protected`)
                for r in &decl.trait_rules {
                    if let TraitRule::Alias {
                        trait_name,
                        method,
                        flags,
                        alias: None,
                        ..
                    } = r
                    {
                        let applies = method.eq_ignore_ascii_case(&f.name)
                            && match trait_name {
                                Some(tn) => tn.eq_ignore_ascii_case(&t.name),
                                None => true,
                            };
                        if applies {
                            let before = nf.flags;
                            if flags & acc::PPP_MASK != 0 {
                                nf.flags = (nf.flags & !acc::PPP_MASK) | (flags & acc::PPP_MASK);
                            }
                            if flags & acc::FINAL != 0 {
                                nf.flags |= acc::FINAL;
                            }
                            // `zend_traits_check_private_final_inheritance`
                            // `zend_traits_check_private_final_inheritance`: the
                            // copy is private+final but the trait's method was
                            // not already final
                            let _ = before;
                            if nf.flags & acc::FINAL != 0
                                && nf.flags & acc::PPP_MASK == acc::PRIVATE
                                && f.flags & acc::FINAL == 0
                                && !f.name.eq_ignore_ascii_case(b"__construct")
                            {
                                let msg = "Private methods cannot be final as they are never overridden by other classes";
                                let file = decl.filename.clone();
                                self.error_at(E::COMPILE_WARNING, msg, file, decl.line_start);
                            }
                        }
                    }
                }
                if let Some(existing) = out.get(lc) {
                    let existing_abstract = existing.is_abstract();
                    if !existing_abstract
                        && !nf.is_abstract()
                        && existing.trait_scope != nf.trait_scope
                    {
                        let et = existing
                            .trait_scope
                            .map(|x| class_by_id(x).name.c_str())
                            .unwrap_or_default();
                        self.link_error(
                            format!(
                                "Trait method {}::{} has not been applied as {}::{}, because of collision with {}::{}",
                                t.name.c_str(),
                                f.name.c_str(),
                                decl.name.c_str(),
                                f.name.c_str(),
                                et,
                                f.name.c_str()
                            ),
                            decl,
                        );
                        return None;
                    }
                    if nf.is_abstract() {
                        continue;
                    }
                }
                out.insert(lc.clone(), FuncRef::new(nf));
            }
        }
        // aliases referring to missing methods
        for r in &decl.trait_rules {
            if let TraitRule::Alias {
                trait_name: Some(tn),
                method,
                ..
            } = r
            {
                if let Some(t) = traits.iter().find(|t| t.name.eq_ignore_ascii_case(tn)) {
                    if !t
                        .methods
                        .contains_key(method.to_ascii_lowercase().as_bytes())
                    {
                        self.link_error(
                            format!(
                                "An alias was defined for {}::{} but this method does not exist",
                                t.name.c_str(),
                                method.c_str()
                            ),
                            decl,
                        );
                        return None;
                    }
                } else if self.find_class(tn).is_none() {
                    self.link_error(format!("Could not find trait {}", tn.c_str()), decl);
                    return None;
                }
            }
        }
        Some(out)
    }

    /// `verify_property_type_compatibility` (the type half): compares the
    /// child property's type with the parent's. Reports the mismatch and
    /// returns false.
    fn verify_property_type_compat(
        &mut self,
        pi: &PropInfo,
        child_ty: &Option<crate::types::TypeDecl>,
        child_class: &ZStr,
        prop: &ZStr,
        decl: &ClassDecl,
        ce_id: u32,
    ) -> bool {
        let parent_ce = class_by_id(pi.ce);
        let Some(parent_ty) = &pi.ty else {
            if child_ty.is_some() {
                self.link_error(
                    format!(
                        "Type of {}::${} must be omitted to match the parent definition in class {}",
                        child_class.c_str(),
                        prop.c_str(),
                        parent_ce.name.c_str()
                    ),
                    decl,
                );
                return false;
            }
            return true;
        };
        if child_ty.as_ref() == Some(parent_ty) {
            return true;
        }
        // `prop_get_variance`: a get-only virtual property is covariant, a
        // set-only one contravariant, everything else invariant
        let (covariant, contravariant) = match (pi.is_virtual(), &pi.hooks[0], &pi.hooks[1]) {
            (true, _, None) => (true, false),
            (true, None, _) => (false, true),
            _ => (true, true),
        };
        use crate::builtins::signature::Compat;
        let mut status = Compat::Ok;
        if let Some(child_ty) = child_ty {
            if covariant {
                status = crate::builtins::signature::covariant_check(
                    self,
                    child_ty,
                    Some(ce_id),
                    parent_ty,
                    Some(pi.ce),
                );
            }
            if status == Compat::Ok && contravariant {
                status = crate::builtins::signature::covariant_check(
                    self,
                    parent_ty,
                    Some(pi.ce),
                    child_ty,
                    Some(ce_id),
                );
            }
        } else {
            status = Compat::Error;
        }
        if status != Compat::Ok {
            let pt = parent_ty.to_string_resolved(
                Some(parent_ce.name.as_bytes()),
                parent_ce.parent.as_ref().map(|p| p.name.as_bytes()),
                None,
                false,
            );
            let prefix = if covariant && !contravariant {
                "subtype of "
            } else if contravariant && !covariant {
                "supertype of "
            } else {
                ""
            };
            self.link_error(
                format!(
                    "Type of {}::${} must be {}{} (as in class {})",
                    child_class.c_str(),
                    prop.c_str(),
                    prefix,
                    pt,
                    parent_ce.name.c_str()
                ),
                decl,
            );
            return false;
        }
        true
    }

    /// `emit_set_hook_type_error`: an abstract parent property with a set hook
    /// that the child does not implement requires the child property type to
    /// be a supertype of the parent hook's value parameter.
    #[allow(
        clippy::too_many_arguments,
        reason = "The linker needs both sides of the inheritance comparison and its diagnostic context"
    )]
    fn verify_property_set_type(
        &mut self,
        pi: &PropInfo,
        child_hooks: &[Option<FuncRef>; 2],
        child_ty: &Option<crate::types::TypeDecl>,
        child_class: &ZStr,
        prop: &ZStr,
        decl: &ClassDecl,
        ce_id: u32,
    ) -> bool {
        use crate::builtins::signature::Compat;
        if pi.flags & acc::ABSTRACT == 0 {
            return true;
        }
        let Some(set_hook) = &pi.hooks[1] else {
            return true;
        };
        if child_hooks[1].is_some() {
            return true;
        }
        let Some(set_ty) = set_hook.params.first().and_then(|p| p.ty.as_ref()) else {
            return true;
        };
        let status = match child_ty {
            Some(child_ty) => crate::builtins::signature::covariant_check(
                self,
                set_ty,
                Some(pi.ce),
                child_ty,
                Some(ce_id),
            ),
            None => Compat::Error,
        };
        if status != Compat::Ok {
            let parent_ce = class_by_id(pi.ce);
            let ts = set_ty.to_string_resolved(
                Some(parent_ce.name.as_bytes()),
                parent_ce.parent.as_ref().map(|p| p.name.as_bytes()),
                None,
                false,
            );
            self.link_error(
                format!(
                    "Set type of {}::${} must be supertype of {} (as in {} {})",
                    child_class.c_str(),
                    prop.c_str(),
                    ts,
                    kind_name(&parent_ce),
                    parent_ce.name.c_str()
                ),
                decl,
            );
            return false;
        }
        true
    }

    /// `do_inheritance_check_on_method` (subset). `child_scope`/`parent_scope`
    /// stand in for Zend's separate scope arguments: a trait's `self` resolves
    /// to the using class in error messages (`fixup_trait_scope`) but its
    /// declaration keeps the literal `self`/`parent` of the trait.
    /// `ce_id` is the class currently being linked — used to park
    /// `INHERITANCE_UNRESOLVED` obligations (looking the name up in
    /// `self.linking` can miss when the check runs after a nested link).
    #[allow(
        clippy::too_many_arguments,
        reason = "The linker needs both sides of the inheritance comparison and its diagnostic context"
    )]
    fn check_method_inheritance(
        &mut self,
        child: &FuncRef,
        child_scope: Option<u32>,
        parent: &FuncRef,
        parent_scope: Option<u32>,
        cname: &ZStr,
        decl: &ClassDecl,
        ce_id: u32,
        check_visibility: bool,
    ) -> bool {
        // a private non-abstract method is not overridable — except a
        // constructor, whose finality and visibility are still enforced
        if parent.flags & acc::PRIVATE != 0
            && !parent.is_abstract()
            && parent.flags & acc::CTOR == 0
        {
            return true;
        }
        // Zend's messages name the parent scope with the child's method name
        // (original case) and the child's effective scope as the class
        let scope_name = |s: Option<u32>| s.map(|id| class_by_id(id).name.c_str());
        // `ZEND_FN_SCOPE_NAME` reads the function's own scope, which for a
        // trait method is still the trait here
        let parent_method = match scope_name(parent.scope.or(parent_scope)) {
            Some(s) => format!("{}::{}", s, child.name.c_str()),
            None => child.name.c_str(),
        };
        let child_class = scope_name(child.scope.or(child_scope)).unwrap_or_else(|| cname.c_str());
        if parent.flags & acc::FINAL != 0 && child.scope != parent.scope {
            let msg = format!("Cannot override final method {}()", parent_method);
            self.func_error(msg, child, decl);
            return false;
        }
        if parent.is_static() != child.is_static() && child.scope != parent.scope {
            let msg = if child.is_static() {
                format!(
                    "Cannot make non static method {}() static in class {}",
                    parent_method, child_class
                )
            } else {
                format!(
                    "Cannot make static method {}() non static in class {}",
                    parent_method, child_class
                )
            };
            self.func_error(msg, child, decl);
            return false;
        }
        if child.is_abstract() && !parent.is_abstract() && child.scope != parent.scope {
            let msg = format!(
                "Cannot make non abstract method {}() abstract in class {}",
                parent_method, child_class
            );
            self.func_error(msg, child, decl);
            return false;
        }
        if parent.flags & acc::CTOR != 0
            && !parent.is_abstract()
            && parent.scope.is_some_and(|s| !class_by_id(s).is_interface())
        {
            // `do_inheritance_check_on_method`: a constructor only has a
            // prototype when that is abstract (or from an interface); with a
            // non-abstract prototype of its own the visibility and signature
            // checks are skipped, so a child may narrow a plain constructor
            let proto = crate::builtins::reflection::prototype_method(parent);
            if proto.is_none_or(|m| !m.is_abstract()) {
                return true;
            }
        }
        if check_visibility
            && vis_rank(child.flags) > vis_rank(parent.flags)
            && child.scope != parent.scope
        {
            // `do_inheritance_check_on_method`: a constructor's visibility is
            // checked against its prototype (an inherited abstract/interface
            // declaration), not against the concrete parent it overrides
            let mut vis = (parent.flags, parent.scope);
            if parent.flags & acc::CTOR != 0
                && let Some(pm) = crate::builtins::reflection::prototype_method(parent)
                && pm.is_abstract()
            {
                vis = (pm.flags, pm.scope);
            }
            if vis_rank(child.flags) > vis_rank(vis.0) && child.scope != vis.1 {
                self.func_error(
                    format!(
                        "Access level to {}() must be {} (as in class {}){}",
                        super::errors::func_display_name(child),
                        super::objects::visibility_str(vis.0),
                        vis.1
                            .map(|s| class_by_id(s).name.c_str())
                            .unwrap_or_default(),
                        if vis.0 & acc::PUBLIC != 0 {
                            ""
                        } else {
                            " or weaker"
                        }
                    ),
                    child,
                    decl,
                );
                return false;
            }
        }
        let (signature_parent, signature_parent_scope) = if parent.flags & acc::CTOR != 0
            && let Some(method) = crate::builtins::reflection::prototype_method(parent)
            && method.is_abstract()
        {
            (method.clone(), method.scope)
        } else {
            (parent.clone(), parent_scope)
        };
        if child.scope != signature_parent.scope {
            let status = crate::builtins::signature::compatible_scoped(
                self,
                child,
                child_scope,
                &signature_parent,
                signature_parent_scope,
            );
            if status != crate::builtins::signature::Compat::Ok {
                let child_proto =
                    crate::builtins::signature::declaration_for_scope(child, child_scope);
                let parent_proto = crate::builtins::signature::declaration_for_scope(
                    &signature_parent,
                    signature_parent_scope,
                );
                let line = child.line_start;
                let file = child
                    .op_array()
                    .map(|o| o.filename.clone())
                    .unwrap_or(decl.filename.clone());
                if status == crate::builtins::signature::Compat::Unresolved {
                    // `INHERITANCE_UNRESOLVED`: hold the check until the class
                    // it names is loaded (add_compatibility_obligation). The
                    // obligation belongs to the class currently being linked.
                    // compatible_scoped already registered the missing names
                    // into `delayed_autoloads`; park the obligation under ce_id.
                    self.unresolved_variance.insert(ce_id);
                    self.delayed_obligations.entry(ce_id).or_default().push(
                        VarianceObligation::Compatibility {
                            child: child.clone(),
                            child_scope,
                            parent: signature_parent.clone(),
                            parent_scope: signature_parent_scope,
                        },
                    );
                    return true;
                }
                if status == crate::builtins::signature::Compat::Warning {
                    // `#[\ReturnTypeWillChange]` suppresses the notice
                    let silent = child
                        .attrs
                        .iter()
                        .any(|a| a.name.eq_ignore_ascii_case(b"ReturnTypeWillChange"));
                    if !silent {
                        self.error_at(
                            E::DEPRECATED,
                            &format!(
                                "Return type of {child_proto} should either be compatible with {parent_proto}, or the #[\\ReturnTypeWillChange] attribute should be used to temporarily suppress the notice"
                            ),
                            file,
                            line,
                        );
                    }
                    return true;
                }
                self.error_at(
                    E::COMPILE_ERROR,
                    &format!("Declaration of {child_proto} must be compatible with {parent_proto}"),
                    file,
                    line,
                );
                return false;
            }
        }
        true
    }

    // ---- constants / defaults / statics ---------------------------------------------------------

    /// Evaluate all class constants (`zend_update_class_constants` subset).
    pub(crate) fn ensure_class_constants(&mut self, ce: &Rc<ClassEntry>) -> bool {
        if ce.defaults_ready.get() {
            return true;
        }
        // constant ASTs are evaluated before the property default tables, so a
        // failing constant stops the instantiation (zend_API.c:1844)
        if !self.update_class_constants(ce) {
            return false;
        }
        self.init_class_defaults(ce);
        self.exception.is_none()
    }

    pub(crate) fn init_class_defaults(&mut self, ce: &Rc<ClassEntry>) {
        if ce.defaults_ready.get() {
            return;
        }
        if let Some(p) = &ce.parent {
            self.init_class_defaults(p);
            if self.exception.is_some() {
                return;
            }
        }
        let mut defaults = vec![Zval::Undef; ce.slots.len()];
        for (i, info) in ce.slots.iter().enumerate() {
            // inherited slots reuse the parent's evaluated default
            if info.ce != ce.id {
                let owner = class_by_id(info.ce);
                if owner.defaults_ready.get()
                    && let Some(v) = owner.defaults.borrow().get(i)
                {
                    defaults[i] = v.clone();
                    continue;
                }
            }
            // Zend consumes a compiled literal into the default table, so the
            // property info keeps no second reference (`zend_compile_prop_decl`).
            // A constant AST stays in place while it evaluates and is only
            // replaced on success (`update_property`), so a re-entrant
            // instantiation from an autoloader evaluates it again (gh10709_2).
            let is_lit = matches!(&*info.default.borrow(), Some(CExpr::Lit(_)));
            let default = if is_lit && !self.fpm_fast_cache {
                info.default.borrow_mut().take()
            } else {
                info.default.borrow().clone()
            };
            let v = match &default {
                None => {
                    // a backed untyped property defaults to null, even when
                    // hooked (`zend_verify_hooked_property`)
                    if info.ty.is_none() && !info.is_virtual() {
                        Zval::Null
                    } else {
                        Zval::Undef
                    }
                }
                Some(CExpr::Lit(v)) => v.clone(),
                Some(e) => {
                    let scope = class_by_id(info.ce);
                    match self.eval_const_expr(e, Some(&scope), Some(ce)) {
                        Some(v) => {
                            let v = if let Some(t) = &info.ty {
                                let ctx = super::typecheck::TypeCtx {
                                    scope: Some(scope.clone()),
                                    called: None,
                                    strict: true,
                                    internal: None,

                                    declared: None,
                                };
                                match self.verify_type(v, t, &ctx) {
                                    Ok(v) => v,
                                    Err(bad) => {
                                        self.type_error(format!(
                                            "Cannot assign {} to property {}::${} of type {}",
                                            bad.value_name(),
                                            scope.name.c_str(),
                                            info.name.c_str(),
                                            t.to_string_plain()
                                        ));
                                        return;
                                    }
                                }
                            } else {
                                v
                            };
                            if self.fpm_fast_cache
                                && is_pure_const_cexpr(e)
                                && !matches!(v, Zval::Obj(_) | Zval::Resource(_) | Zval::Ref(_))
                            {
                                let _arena = crate::mem::pause();
                                *info.default.borrow_mut() = Some(CExpr::Lit(v.clone()));
                            }
                            v
                        }
                        None => {
                            return;
                        }
                    }
                }
            };
            defaults[i] = v;
        }
        // xsltMaxDepth/xsltMaxVars are library globals, so ext/xsl fills the
        // two XSLTProcessor defaults in when it creates the object.
        #[cfg(feature = "ext-xsl")]
        crate::builtins::xsl::init_class_defaults(ce, &mut defaults);
        *ce.defaults.borrow_mut() = defaults;
        ce.defaults_ready.set(true);
    }

    /// Initialize static property values on first use.
    pub(crate) fn init_statics(&mut self, ce: &Rc<ClassEntry>) -> bool {
        if ce.statics_ready.get() {
            return true;
        }
        if let Some(p) = &ce.parent
            && !self.init_statics(p)
        {
            return false;
        }
        ce.statics_ready.set(true);
        for info in ce.props.values() {
            if !info.is_static() || info.ce != ce.id {
                continue;
            }
            let cell = ce.statics[info.slot as usize].clone();
            if !cell.borrow().is_undef() {
                continue;
            }
            let default_expr = info.default.borrow().clone();
            let v = match &default_expr {
                None => {
                    if info.ty.is_none() {
                        Zval::Null
                    } else {
                        Zval::Undef
                    }
                }
                Some(CExpr::Lit(v)) => v.clone(),
                Some(e) => match self.eval_const_expr(e, Some(ce), Some(ce)) {
                    Some(v) => {
                        if self.fpm_fast_cache
                            && is_pure_const_cexpr(e)
                            && !matches!(v, Zval::Obj(_) | Zval::Resource(_) | Zval::Ref(_))
                        {
                            let _arena = crate::mem::pause();
                            *info.default.borrow_mut() = Some(CExpr::Lit(v.clone()));
                        }
                        v
                    }
                    None => {
                        ce.statics_ready.set(false);
                        return false;
                    }
                },
            };
            *cell.borrow_mut() = v;
        }
        true
    }

    /// `zend_deprecated_class_constant` for a `#[\Deprecated]` constant.
    fn deprecated_class_constant(&mut self, c: &ClassConst, name: &[u8]) {
        if c.attrs.is_empty() {
            return;
        }
        // `zend_deprecated_class_constant` passes c->ce as its scope; the
        // message may read this very constant, so skip a re-entrant report
        let id: ZStr = [c.ce.to_string().as_bytes(), b"::", &c.name]
            .concat()
            .into();
        if self.deprecating.contains(&id) {
            return;
        }
        let ce = class_by_id(c.ce);
        self.deprecating.push(id);
        let since_message = deprecation_suffix(self, &c.attrs, Some(&ce));
        self.deprecating.pop();
        let Some((since, message)) = since_message else {
            return;
        };
        let what = if c.flags & acc::CASE != 0 {
            "Enum case"
        } else {
            "Constant"
        };
        let mut msg = format!(
            "{what} {}::{} is deprecated",
            ce.name.c_str(),
            String::from_utf8_lossy(name)
        );
        if !since.is_empty() {
            msg.push_str(&format!(" since {since}"));
        }
        if !message.is_empty() {
            msg.push_str(&format!(", {message}"));
        }
        // a user class constant reports E_USER_DEPRECATED (zend_execute.c)
        let level = if ce.flags & cflags::INTERNAL != 0 {
            E::DEPRECATED
        } else {
            E::USER_DEPRECATED
        };
        self.error(level, msg);
    }

    /// Class constant fetch with visibility (`zend_get_class_constant_ex`).
    pub(crate) fn class_constant(
        &mut self,
        fi: usize,
        ce: &Rc<ClassEntry>,
        name: &[u8],
        silent: bool,
    ) -> Option<Zval> {
        let scope = self.scope_of(fi);
        self.class_constant_scoped(ce, name, scope.as_ref(), silent)
    }

    pub fn class_constant_scoped(
        &mut self,
        ce: &Rc<ClassEntry>,
        name: &[u8],
        scope: Option<&Rc<ClassEntry>>,
        silent: bool,
    ) -> Option<Zval> {
        self.class_constant_named(ce, name, scope, silent, &ce.name, false)
    }

    /// The same, with the text an "Undefined constant" error names: a
    /// const-expression fetch reports the class as written, not resolved.
    ///
    /// `mark` is set for `zend_get_class_constant_ex` (const expr, `constant()`,
    /// `defined()`). The VM opcode and `zend_update_class_constants` pass false:
    /// they update a constant without marking it, so a cycle is reported on the
    /// constant the expression fetched, spelled as written.
    pub(crate) fn class_constant_named(
        &mut self,
        ce: &Rc<ClassEntry>,
        name: &[u8],
        scope: Option<&Rc<ClassEntry>>,
        silent: bool,
        shown: &[u8],
        mark: bool,
    ) -> Option<Zval> {
        let Some(c) = ce.consts.get(name).cloned() else {
            let mut m = b"Undefined constant ".to_vec();
            m.extend_from_slice(shown);
            m.extend_from_slice(b"::");
            m.extend_from_slice(name);
            self.throw_error_bytes("Error", &m);
            return None;
        };
        if c.flags & (acc::PRIVATE | acc::PROTECTED) != 0 && scope.map(|s| s.id) != Some(c.ce) {
            let decl = class_by_id(c.ce);
            let ok = c.flags & acc::PRIVATE == 0 && super::objects::check_protected(&decl, scope);
            if !ok {
                self.plain_error(format!(
                    "Cannot access {} constant {}::{}",
                    super::objects::visibility_str(c.flags),
                    String::from_utf8_lossy(shown),
                    String::from_utf8_lossy(name)
                ));
                return None;
            }
        }
        if ce.flags & cflags::TRAIT != 0 && !silent {
            // `zend_get_constant_ex`: a trait constant has no direct access
            self.throw_error(
                "Error",
                format!(
                    "Cannot access trait constant {}::{} directly",
                    String::from_utf8_lossy(shown),
                    String::from_utf8_lossy(name)
                ),
            );
            return None;
        }
        // while a constant expression is being evaluated a class-constant
        // read is still reported: `zend_get_constant_ex` calls
        // zend_deprecated_class_constant before resolving the AST, so the
        // message's own reads warn too (GH-18461's silence only applies to
        // evaluating the constant itself)
        if !silent {
            self.deprecated_class_constant(&c, name);
        }
        let pending = c.value.borrow().is_undef() && c.expr.is_some();
        if pending && mark {
            if c.evaluating.get() {
                self.plain_error(format!(
                    "Cannot declare self-referencing constant {}::{}",
                    String::from_utf8_lossy(shown),
                    String::from_utf8_lossy(name)
                ));
                return None;
            }
            c.evaluating.set(true);
        }
        let v = self.const_value(ce, &c);
        if pending && mark {
            c.evaluating.set(false);
        }
        v
    }

    /// `zend_update_class_constants`: evaluate every constant AST of `ce`
    /// (`ce.consts` already contains inherited non-overridden constants).
    pub(crate) fn update_class_constants(&mut self, ce: &Rc<ClassEntry>) -> bool {
        let consts: Vec<Rc<ClassConst>> = ce.consts.values().cloned().collect();
        for c in consts {
            // `Z_TYPE(c->value) == IS_CONSTANT_AST`
            let pending = c.value.borrow().is_undef();
            if c.flags & acc::CASE != 0 || !pending {
                continue;
            }
            if c.expr.is_some() {
                let owner = class_by_id(c.ce);
                if self.const_value(&owner, &c).is_none() {
                    return false;
                }
            }
        }
        true
    }

    /// Evaluate (once) and return a class constant's value.
    pub(crate) fn const_value(&mut self, ce: &Rc<ClassEntry>, c: &Rc<ClassConst>) -> Option<Zval> {
        if c.flags & acc::CASE != 0 {
            let owner = class_by_id(c.ce);
            return crate::builtins::enums::enum_case(self, &owner, &c.name);
        }
        let v = c.value.borrow().clone();
        if !v.is_undef() {
            return Some(v);
        }
        let Some(e) = c.expr.clone() else {
            return Some(Zval::Null);
        };
        let owner = class_by_id(c.ce);
        // `zend_update_class_constant` evaluates the AST without deprecation
        // diagnostics; only later fetches report them (GH-18461). The visited
        // mark lives on the fetch (`class_constant_named`), not here: the VM
        // opcode updates a constant without marking it.
        let saved = std::mem::replace(&mut self.const_eval_silent, true);
        let r = self.eval_const_expr_ex(&e, Some(&owner), Some(ce), true);
        self.const_eval_silent = saved;
        let v = r?;
        if let Some(t) = &c.ty {
            // Typed class constants never coerce (no `__toString` for a
            // `string` constant): `zend_verify_class_constant_type` is strict.
            let ctx = super::typecheck::TypeCtx {
                scope: Some(owner.clone()),
                called: Some(ce.clone()),
                strict: true,
                internal: None,

                declared: None,
            };
            match self.verify_type(v.clone(), t, &ctx) {
                Ok(v2) => {
                    *c.value.borrow_mut() = v2.clone();
                    return Some(v2);
                }
                Err(bad) => {
                    self.type_error(format!(
                        "Cannot assign {} to class constant {}::{} of type {}",
                        bad.value_name(),
                        owner.name.c_str(),
                        c.name.c_str(),
                        t.to_string_plain()
                    ));
                    return None;
                }
            }
        }
        *c.value.borrow_mut() = v.clone();
        Some(v)
    }
}

/// A signature check held back because a class it names was not loaded
/// (`variance_obligation`, zend_inheritance.c:3110).
pub enum VarianceObligation {
    Compatibility {
        child: FuncRef,
        child_scope: Option<u32>,
        parent: FuncRef,
        parent_scope: Option<u32>,
    },
    /// Parent/interface is still nearly-linked; finish it before us
    /// (`OBLIGATION_DEPENDENCY`).
    Dependency { dependency: crate::class::ClassId },
    /// A set hook's value parameter could not be compared because a class it
    /// names was not loaded (`OBLIGATION_PROPERTY_HOOK`).
    HookVariance {
        prop_ty: crate::types::TypeDecl,
        param_ty: crate::types::TypeDecl,
        class_name: ZStr,
        prop: ZStr,
        param_name: ZStr,
    },
}

/// `CG(delayed_variance_obligations)` bookkeeping lives on the Vm; these are
/// the free functions that resolve it after the delayed autoloads ran.
impl Vm<'_> {
    /// `load_delayed_classes` + `resolve_delayed_variance_obligations`.
    pub(crate) fn finish_delayed_variance(&mut self, ce: &Rc<ClassEntry>) -> bool {
        // `load_delayed_classes`: every name a signature check could not
        // resolve is autoloaded now (each one once -- an absent class stays
        // absent, and the held check reports it).
        while let Some(name) = self.delayed_autoloads.first().cloned() {
            self.delayed_autoloads.remove(0);
            if self.exception.is_some() || self.bailout {
                return false;
            }
            self.find_class(&name);
            if self.exception.is_some() {
                // `zend_exception_uncaught_error("During inheritance of %s, while autoloading %s")`
                self.exception_uncaught_error(&format!(
                    "During inheritance of {}, while autoloading {}",
                    ce.name.c_str(),
                    name.c_str()
                ));
                return false;
            }
            // A nested DECLARE_CLASS may have resolved our obligations via an
            // OBLIGATION_DEPENDENCY and already emitted a variance fatal.
            if self.bailout {
                return false;
            }
        }
        if self.bailout {
            return false;
        }
        if self.unresolved_variance.contains(&ce.id) {
            self.resolve_delayed_variance_obligations(ce)
        } else {
            true
        }
    }

    /// `resolve_delayed_variance_obligations`: re-run the held checks, which
    /// emit their own error when a class is still missing.
    fn resolve_delayed_variance_obligations(&mut self, ce: &Rc<ClassEntry>) -> bool {
        let Some(obligations) = self.delayed_obligations.remove(&ce.id) else {
            self.unresolved_variance.remove(&ce.id);
            return true;
        };
        let mut ok = true;
        for ob in obligations {
            match ob {
                VarianceObligation::Dependency { dependency } => {
                    // Finish the nearly-linked parent/interface first so its
                    // variance fatal fires inside our DECLARE_CLASS, before
                    // any trailing `var_dump(new Self)` in the autoloader.
                    if self.unresolved_variance.contains(&dependency) {
                        let dep = class_by_id(dependency);
                        if !self.resolve_delayed_variance_obligations(&dep) {
                            ok = false;
                            if self.exception.is_some() || self.bailout {
                                return false;
                            }
                        }
                    }
                }
                VarianceObligation::HookVariance {
                    prop_ty,
                    param_ty,
                    class_name,
                    prop,
                    param_name,
                } => {
                    if crate::builtins::signature::covariant_check(
                        self,
                        &prop_ty,
                        Some(ce.id),
                        &param_ty,
                        Some(ce.id),
                    ) != crate::builtins::signature::Compat::Ok
                    {
                        self.error_at(
                            E::COMPILE_ERROR,
                            &format!(
                                "Type of parameter ${} of hook {}::${}::set must be compatible with property type",
                                param_name.c_str(),
                                class_name.c_str(),
                                prop.c_str()
                            ),
                            ce.filename.clone().unwrap_or_default(),
                            ce.line_start,
                        );
                        ok = false;
                        if self.exception.is_some() || self.bailout {
                            return false;
                        }
                    }
                }
                VarianceObligation::Compatibility {
                    child,
                    child_scope,
                    parent,
                    parent_scope,
                } => {
                    if !self.check_deferred_compatibility(
                        &child,
                        child_scope,
                        &parent,
                        parent_scope,
                        ce,
                    ) {
                        ok = false;
                        if self.exception.is_some() || self.bailout {
                            return false;
                        }
                    }
                }
            }
        }
        self.unresolved_variance.remove(&ce.id);
        ok
    }

    /// `check_unrecoverable_load_failure`: a class that variance already
    /// depended on cannot be removed from the table and re-thrown as a
    /// catchable exception (`zend_inheritance.c`).
    fn check_unrecoverable_load_failure(&mut self, id: crate::class::ClassId, name: &ZStr) {
        if !self.unlinked_uses.remove(&id) {
            return;
        }
        if self.exception.is_none() {
            return;
        }
        self.exception_uncaught_error(&format!(
            "During inheritance of {} with variance dependencies",
            name.c_str()
        ));
    }

    fn check_deferred_compatibility(
        &mut self,
        child: &FuncRef,
        child_scope: Option<u32>,
        parent: &FuncRef,
        parent_scope: Option<u32>,
        ce: &Rc<ClassEntry>,
    ) -> bool {
        use crate::builtins::signature::Compat;
        let status = crate::builtins::signature::compatible_scoped(
            self,
            child,
            child_scope,
            parent,
            parent_scope,
        );
        if status == Compat::Ok {
            return true;
        }
        let child_proto = crate::builtins::signature::declaration_for_scope(child, child_scope);
        let parent_proto = crate::builtins::signature::declaration_for_scope(parent, parent_scope);
        let line = child.line_start;
        let file = child
            .op_array()
            .map(|o| o.filename.clone())
            .unwrap_or_else(|| ce.filename.clone().unwrap_or_default());
        if status == Compat::Unresolved {
            // `emit_incompatible_method_error`: a still-pending autoload name
            // yields "Could not check ... because class X is not available".
            // When every delayed name was already tried and the check is still
            // unresolved (cycles / unlinked_instanceof giving up), Zend reports
            // a plain incompatibility instead (`infinite_recursion.phpt`).
            let missing = self
                .delayed_autoloads
                .first()
                .map(|n| n.c_str())
                .unwrap_or_default();
            let msg = if missing.is_empty() {
                format!("Declaration of {child_proto} must be compatible with {parent_proto}")
            } else {
                format!(
                    "Could not check compatibility between {child_proto} and {parent_proto}, because class {missing} is not available"
                )
            };
            self.error_at(E::COMPILE_ERROR, &msg, file, line);
            return false;
        }
        if status == Compat::Warning {
            let silent = child
                .attrs
                .iter()
                .any(|a| a.name.eq_ignore_ascii_case(b"ReturnTypeWillChange"));
            if !silent {
                self.error_at(
                    E::DEPRECATED,
                    &format!(
                        "Return type of {child_proto} should either be compatible with {parent_proto}, or the #[\\ReturnTypeWillChange] attribute should be used to temporarily suppress the notice"
                    ),
                    file,
                    line,
                );
            }
            return true;
        }
        self.error_at(
            E::COMPILE_ERROR,
            &format!("Declaration of {child_proto} must be compatible with {parent_proto}"),
            file,
            line,
        );
        false
    }
}

/// Zend appends inherited members after the class's own, so a listing walks
/// own entries first (in declaration order) then the inherited ones.
fn own_first<T>(map: IndexMap<ZStr, T>, own: impl Fn(&T) -> bool) -> IndexMap<ZStr, T> {
    let mut mine = IndexMap::with_capacity_and_hasher(map.len(), Default::default());
    let mut rest = Vec::new();
    for (k, v) in map {
        if own(&v) {
            mine.insert(k, v);
        } else {
            rest.push((k, v));
        }
    }
    mine.extend(rest);
    mine
}

/// `do_inherit_property`'s set-visibility check: a get-only virtual parent
/// property has no set side to narrow.
fn set_visibility_error(
    parent: &crate::class::PropInfo,
    child_flags: u32,
    cname: &ZStr,
    pname: &ZStr,
) -> Option<String> {
    let parent_get_only =
        parent.flags & acc::VIRTUAL != 0 && parent.hooks[1].is_none() && parent.hooks[0].is_some();
    if child_flags & acc::PPP_SET_MASK == 0 || parent_get_only {
        return None;
    }
    let mut parent_set = parent.flags & acc::PPP_SET_MASK;
    if parent_set == 0 {
        parent_set = match parent.flags & acc::PPP_MASK {
            acc::PUBLIC => acc::PUBLIC_SET,
            acc::PROTECTED => acc::PROTECTED_SET,
            _ => acc::PRIVATE_SET,
        };
    }
    if set_rank(child_flags & acc::PPP_SET_MASK) <= set_rank(parent_set) {
        return None;
    }
    let pv = if parent.flags & acc::PRIVATE_SET != 0 {
        "private(set)"
    } else if parent.flags & acc::PROTECTED_SET != 0 {
        "protected(set)"
    } else {
        "omitted"
    };
    Some(format!(
        "Set access level of {}::${} must be {} (as in class {}){}",
        cname.c_str(),
        pname.c_str(),
        pv,
        class_by_id(parent.ce).name.c_str(),
        if parent.flags & acc::PPP_SET_MASK != 0 {
            " or weaker"
        } else {
            ""
        }
    ))
}

fn vis_rank(flags: u32) -> u8 {
    if flags & acc::PRIVATE != 0 {
        2
    } else if flags & acc::PROTECTED != 0 {
        1
    } else {
        0
    }
}

/// Rank of a `PPP_SET_MASK` visibility: private(set) 2, protected(set) 1,
/// public(set) 0 (`zend_visibility_to_set_visibility` order).
fn set_rank(flags: u32) -> u8 {
    if flags & acc::PRIVATE_SET != 0 {
        2
    } else if flags & acc::PROTECTED_SET != 0 {
        1
    } else {
        0
    }
}

/// `property_has_operation`: a backed property always provides `get`, and
/// `set` too unless it is readonly. Hooked properties are covered by the
/// `hooks[kind]` test in the caller.
fn property_has_operation(flags: u32, hook: usize) -> bool {
    flags & acc::VIRTUAL == 0 && (hook == 0 || flags & acc::READONLY == 0)
}

/// `property_has_operation` including the hook list (`inherit_property_hook`).
fn prop_has_hook_op(info: &crate::class::PropInfo, hook: usize) -> bool {
    property_has_operation(info.flags, hook) || info.hooks[hook].is_some()
}

fn rebind_hooks(h: &[Option<FuncRef>; 2], id: u32) -> [Option<FuncRef>; 2] {
    let r = |f: &Option<FuncRef>| {
        f.as_ref().map(|f| {
            let mut nf = (**f).clone();
            if nf.scope.is_none() {
                nf.scope = Some(id);
            }
            FuncRef::new(nf)
        })
    };
    [r(&h[0]), r(&h[1])]
}

pub(crate) fn build_magic(methods: &IndexMap<ZStr, FuncRef>) -> Magic {
    let get = |n: &[u8]| {
        methods
            .get(n)
            .cloned()
            .filter(|f| !matches!(f.body, FuncBody::None) || true)
    };
    Magic {
        ctor: get(b"__construct"),
        dtor: get(b"__destruct"),
        clone: get(b"__clone"),
        get: get(b"__get"),
        set: get(b"__set"),
        isset: get(b"__isset"),
        unset: get(b"__unset"),
        call: get(b"__call"),
        callstatic: get(b"__callstatic"),
        tostring: get(b"__tostring"),
        invoke: get(b"__invoke"),
        debug_info: get(b"__debuginfo"),
        serialize: get(b"__serialize"),
        unserialize: get(b"__unserialize"),
    }
}

#[allow(dead_code)]
fn _unused(c: &ClassEntry) -> &'static str {
    kind_name_cap(c)
}

/// `get_deprecation_suffix_from_attribute`: `(since, message)` of the
/// `#[\Deprecated]` attribute, with its arguments evaluated (`name:` binds a
/// parameter, the rest positionally). `None` when the attribute is missing or
/// an argument fails to evaluate.
pub(crate) fn deprecation_suffix(
    vm: &mut Vm,
    attrs: &[crate::func::AttrDecl],
    scope: Option<&Rc<ClassEntry>>,
) -> Option<(String, String)> {
    let a = attrs
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(b"Deprecated"))?;
    if a.args.is_empty() {
        return Some((String::new(), String::new()));
    }
    // the arguments go through the real constructor, so a bad one raises its
    // TypeError exactly as `zend_get_attribute_object` would
    let o = crate::builtins::reflection::deprecated_object(vm, a, scope)?;
    let read = |name: &[u8]| match o.ce().props.get(name) {
        Some(p) => match o.props.borrow().get(p.slot as usize) {
            // an attribute message is printed whole, NUL bytes included
            Some(Zval::Str(s)) => s.to_string_lossy(),
            _ => String::new(),
        },
        None => String::new(),
    };
    Some((read(b"since"), read(b"message")))
}

//! Property fast paths, class resolution and constant caches.

use super::slots::{slot_has_no_owner, store_temporary, write_slot_fast};
use super::{can_release_slot, local_or_literal_int, slot_is_safe_overwrite};
use crate::array::ArrayHandle;
use crate::opcode::{Op, OpArray, Opcode, Operand, fetch_class};
use crate::vm::Vm;
use crate::zval::Zval;
use std::rc::Rc;

/// Class constant cache indices normally address the declaration table.
/// Initialized enum cases instead address the request's singleton table.
const ENUM_CASE_INDEX: usize = 1 << (usize::BITS - 1);

#[inline(always)]
pub(super) fn fused_property_array_scalar_write(
    scope: Option<crate::class::ClassId>,
    slots: &mut [Zval],
    oa: &OpArray,
    ops: &[Op],
    ip: usize,
) -> bool {
    let begin = &ops[ip];
    let Some(property) = ops.get(ip + 1) else {
        return false;
    };
    let Some(dim) = ops.get(ip + 2) else {
        return false;
    };
    let Some(data) = ops.get(ip + 3) else {
        return false;
    };
    let Operand::Cv(object_slot) = begin.op1 else {
        return false;
    };
    let Operand::Cv(value_slot) = data.op1 else {
        return false;
    };
    if begin.ext != crate::opcode::path_base::VAR
        || property.code != Opcode::PathObj
        || dim.code != Opcode::AssignDim
        || dim.op1 != Operand::Path
        || !dim.result.is_unused()
        || data.code != Opcode::OpData
        || !matches!(
            dim.op2,
            Operand::Const(index)
                if matches!(oa.literals.get(index as usize), Some(Zval::Long(0)))
        )
    {
        return false;
    }
    let Some(Zval::Long(value)) = slots.get(value_slot as usize) else {
        return false;
    };
    let value = *value;
    let Some(Zval::Obj(object)) = slots.get(object_slot as usize) else {
        return false;
    };
    let Some(slot) = crate::vm::objects::path_property_slot(object, scope, oa, property, true)
    else {
        return false;
    };
    let mut props = object.props.borrow_mut();
    let Zval::Arr(owner) = &mut props[slot] else {
        return false;
    };
    let Some(array) = ArrayHandle::get_mut(owner) else {
        return false;
    };
    array.overwrite_packed_scalar(0, Zval::Long(value))
}

#[inline(always)]
pub(super) fn fused_property_add(
    this: Option<&crate::object::ZObj>,
    scope: Option<crate::class::ClassId>,
    slots: &[Zval],
    oa: &OpArray,
    ops: &[Op],
    ip: usize,
) -> Option<(u32, u32, u32, i64)> {
    let fetch = ops.get(ip)?;
    let add = ops.get(ip + 1)?;
    let Operand::Tmp(result) = fetch.result else {
        return None;
    };
    let Operand::Cv(acc) = add.op1 else {
        return None;
    };
    let Operand::Tmp(add_temp) = add.result else {
        return None;
    };
    if result == acc
        || result == add_temp
        || acc == add_temp
        || !slot_is_safe_overwrite(slots.get(result as usize)?)
        || !slot_is_safe_overwrite(slots.get(add_temp as usize)?)
    {
        return None;
    }
    let object = crate::vm::objects::property_receiver(this, slots, fetch.op1)?;
    if object.flags() & crate::vm::objects::PROPERTY_CACHE_BLOCKED_FLAGS != 0 {
        return None;
    }
    let offset = oa.property_cache.get(fetch.ext, object.ce().id, scope)?;
    let value = match object.props.borrow().get(offset)? {
        Zval::Long(value) => *value,
        _ => return None,
    };
    let Zval::Long(current) = slots.get(acc as usize)? else {
        return None;
    };
    let sum = current.checked_add(value)?;
    Some((result, add_temp, acc, sum))
}

/// Only retire OP_DATA after a successful write. The ordinary handler
/// still needs the original source if the integer operation overflows.
#[inline(never)]
pub(super) fn try_integer_property_update(
    oa: &OpArray,
    scope: Option<crate::class::ClassId>,
    this: Option<&crate::object::ZObj>,
    slots: &mut [Zval],
    ip: usize,
) -> Option<usize> {
    let op = &oa.ops[ip];
    let result = match op.result {
        Operand::Unused => None,
        Operand::Tmp(i) if slot_is_safe_overwrite(&slots[i as usize]) => Some(i),
        _ => return None,
    };
    let (last, source, rhs) = if op.code == Opcode::AssignObjOp {
        let data = oa.ops[ip + 1].op1;
        let value = match data {
            Operand::Cv(i) | Operand::Tmp(i) => &slots[i as usize],
            Operand::Const(i) => &oa.literals[i as usize],
            _ => return None,
        };
        let Zval::Long(n) = value else {
            return None;
        };
        (ip + 1, data, *n)
    } else {
        (ip, Operand::Unused, 1)
    };
    let value = crate::vm::objects::update_integer_property(oa, scope, this, slots, op, rhs)?;
    if let Operand::Tmp(i) = source {
        write_slot_fast(&mut slots[i as usize], Zval::Undef);
    }
    Some(match result {
        Some(i) => store_temporary(slots, &oa.ops, last, i, Zval::Long(value)),
        None => last + 1,
    })
}

#[inline]
pub(super) fn paired_property_integer_operands(
    first: Option<i64>,
    second: Option<i64>,
    op1: Operand,
    op2: Operand,
    first_tmp: u32,
    second_tmp: u32,
) -> Option<(i64, i64)> {
    if first_tmp == second_tmp {
        return None;
    }
    let (first, second) = (first?, second?);
    match (op1, op2) {
        (Operand::Tmp(left), Operand::Tmp(right)) if left == first_tmp && right == second_tmp => {
            Some((first, second))
        }
        (Operand::Tmp(left), Operand::Tmp(right)) if left == second_tmp && right == first_tmp => {
            Some((second, first))
        }
        _ => None,
    }
}

/// Borrow a declared integer for a comparison. Both temporary slots may
/// still contain unrelated scalars from earlier branches. The fused path
/// can skip writing either slot, so neither may hold a live owner.
#[inline(always)]
pub(super) fn integer_property_operands(
    property: &Zval,
    slots: &[Zval],
    literals: &[Zval],
    cmp: &Op,
    dst: u32,
) -> Option<(i64, i64, u32, Option<u32>)> {
    let (Zval::Long(value), Operand::Tmp(result)) = (property, cmp.result) else {
        return None;
    };
    if !slot_has_no_owner(&slots[dst as usize]) || !slot_has_no_owner(&slots[result as usize]) {
        return None;
    }
    let other = if cmp.op1 == Operand::Tmp(dst) {
        cmp.op2
    } else if cmp.op2 == Operand::Tmp(dst) {
        cmp.op1
    } else {
        return None;
    };
    let (n, consumed) = match other {
        Operand::Tmp(i) if i != dst && i != result => match slots[i as usize] {
            Zval::Long(n) => (n, Some(i)),
            _ => return None,
        },
        _ => (local_or_literal_int(slots, literals, other)?, None),
    };
    let (x, y) = if other == cmp.op2 {
        (*value, n)
    } else {
        (n, *value)
    };
    Some((x, y, result, consumed))
}

/// Continue a run of declared writes while the receiver and its storage
/// cannot change. A miss leaves the first uncommitted assignment intact.
pub(super) fn write_adjacent_properties(
    oa: &OpArray,
    scope: Option<crate::class::ClassId>,
    object: &crate::object::ZObj,
    props: &mut [Zval],
    locals: &[Zval],
    mut ip: usize,
) -> usize {
    let class = object.ce().id;
    // mark_adjacent_property_consumers proved the next instruction pair
    // uses the same receiver, a literal property and a local or literal RHS.
    while oa.ops[ip - 1].jmp != 0 {
        let assign = &oa.ops[ip];
        let data = &oa.ops[ip + 1];
        let Some((slot, accepted)) = oa.property_cache.get_write(assign.jmp, class, scope) else {
            break;
        };
        // Only the original handler may consume temporaries or update a
        // reference. No callback can run while the property table is borrowed.
        let value = match data.op1 {
            Operand::Const(i) => &oa.literals[i as usize],
            Operand::Cv(i) => &locals[i as usize],
            _ => break,
        };
        if object.slot_flag(slot) != 0
            || matches!(value, Zval::Undef | Zval::Ref(_) | Zval::Indirect(_))
            || !accepted.accepts(value)
            || !can_release_slot(&props[slot])
        {
            break;
        }
        write_slot_fast(&mut props[slot], value.clone());
        ip += 2;
    }
    ip
}

/// The caller has checked the incoming value and the property site. A
/// reference can still carry type constraints from other declarations.
/// Releasing a reference handle after a scalar write cannot add a GC root.
#[inline(never)]
pub(super) fn overwrite_property_reference(
    reference: &crate::zval::ZRef,
    source: Operand,
    locals: &[Zval],
    literals: &[Zval],
    temps: &mut [Zval],
) -> bool {
    if reference.has_sources() {
        return false;
    }
    let mut current = reference.borrow_mut();
    if !can_release_slot(&current) {
        return false;
    }
    let value = match source {
        Operand::Cv(i) => &locals[i as usize],
        Operand::Const(i) => &literals[i as usize],
        Operand::Tmp(_) => &temps[0],
        _ => return false,
    };
    if reference.0.gc_idx.get() == 0 && !slot_is_safe_overwrite(value) {
        return false;
    }
    let value = if matches!(source, Operand::Tmp(_)) {
        std::mem::take(&mut temps[0])
    } else {
        value.clone()
    };
    write_slot_fast(&mut current, value);
    true
}

/// Look up a previously resolved literal property. Late static binding and
/// closure rebinding can change the receiver and visibility independently.
#[inline]
pub(super) fn cached_static_property(
    frame: &crate::vm::Frame,
    op: &Op,
) -> Option<(Rc<std::cell::RefCell<Zval>>, u32)> {
    let cache = &frame.oa()?.property_cache;
    let scope_id = frame.scope();
    let cell = |class: &crate::class::ClassEntry, index: usize, mask: u32| {
        if !class.statics_ready.get() {
            return None;
        }
        Some((class.statics.get(index)?.clone(), mask))
    };
    if matches!(op.op1, Operand::Const(_)) {
        let (id, index, mask) = cache.named_static(op.jmp, scope_id)?;
        return crate::class::query_class_by_id(id, |class| cell(class, index, mask))?;
    }
    let id = relative_class_id(op, scope_id, frame.called_scope())?;
    let (index, write) = cache.get_write(op.jmp, id, scope_id)?;
    crate::class::query_class_by_id(id, |class| cell(class, index, write.mask))?
}

#[inline]
fn relative_class_id(
    op: &Op,
    scope: Option<crate::class::ClassId>,
    called: Option<crate::class::ClassId>,
) -> Option<crate::class::ClassId> {
    match op.ext & 0xff {
        fetch_class::SELF => scope,
        fetch_class::PARENT => {
            crate::class::query_class_by_id(scope?, |ce| ce.parent.as_ref().map(|p| p.id))?
        }
        _ => called,
    }
}

impl Vm<'_> {
    pub(crate) fn this_or_error(&mut self, fi: usize) -> Option<crate::object::ZObj> {
        match &self.frames[fi].this {
            Some(t) => Some(t.clone()),
            None => {
                self.plain_error("Using $this when not in object context");
                None
            }
        }
    }

    pub(crate) fn op_fetch_constant(&mut self, fi: usize, op: &Op) {
        let name = self.lit(
            fi,
            match op.op1 {
                Operand::Const(i) => i,
                _ => return,
            },
        );
        let Zval::Str(name) = name else { return };
        if let Some(v) = self.lookup_constant(&name, false) {
            self.set(fi, op.result, v);
            return;
        }
        if let Operand::Const(i) = op.op2
            && let Zval::Str(fb) = self.lit(fi, i)
            && let Some(v) = self.lookup_constant(&fb, false)
        {
            self.set(fi, op.result, v);
            return;
        }
        if self.exception.is_none() {
            self.plain_error(format!("Undefined constant \"{}\"", name.to_string_lossy()));
        }
    }

    pub(super) fn op_fetch_class_constant(&mut self, fi: usize, op: &Op) {
        let frame = &self.frames[fi];
        if op.jmp != 0
            && let Some(oa) = frame.oa()
            && let Some(value) =
                Self::cached_class_constant(oa, frame.scope(), frame.called_scope(), op)
        {
            self.set(fi, op.result, value);
            return;
        }
        let Some(ce) = self.resolve_class_operand(fi, op.op1, op.ext & 0xff) else {
            return;
        };
        let n = self.rd(fi, op.op2);
        let Zval::Str(name) = n else {
            self.type_error(format!(
                "Cannot use value of type {} as class constant name",
                n.value_name()
            ));
            return;
        };
        // `Foo::{$name}` with "class" (any case) is the class name itself
        if name.as_bytes().eq_ignore_ascii_case(b"class") {
            self.set(fi, op.result, Zval::Str(ce.name.clone()));
            return;
        }
        if op.jmp != 0
            && matches!(op.op1, Operand::Const(_))
            && !self.unresolved_variance.contains(&ce.id)
            && let Some(oa) = self.frames[fi].oa()
            && let Some(value) =
                Self::cache_class_constant(oa, self.frames[fi].scope(), op.jmp, &ce, &name)
        {
            self.set(fi, op.result, value);
            return;
        }
        if let Some(v) = self.class_constant(fi, &ce, &name, false) {
            self.set(fi, op.result, v);
        }
    }

    /// Resolve the current scope independently of the mutable slot slice.
    /// A rebound closure or a late static call can change it between hits.
    pub(crate) fn cached_class_constant(
        oa: &OpArray,
        scope: Option<crate::class::ClassId>,
        called_scope: Option<crate::class::ClassId>,
        op: &Op,
    ) -> Option<Zval> {
        let cache = &oa.class_constant_cache;
        if !op.op1.is_unused() {
            if let Some(value) = cache.get_named_const_value(op.jmp, scope) {
                return Some(value);
            }
            let (id, index) = cache.get_named(op.jmp)?;
            return crate::class::query_class_by_id(id, |class| {
                Self::cached_class_constant_value(scope, class, index)
            })?;
        }
        let id = relative_class_id(op, scope, called_scope)?;
        if let Some(value) = cache.get_const_value(op.jmp, id, scope) {
            return Some(value);
        }
        crate::class::query_class_by_id(id, |class| {
            if let Some(index) = cache.get(op.jmp, id) {
                return Self::cached_class_constant_value(scope, class, index);
            }
            let Operand::Const(literal) = op.op2 else {
                return None;
            };
            let Zval::Str(name) = &oa.literals[literal as usize] else {
                return None;
            };
            Self::cache_class_constant(oa, scope, op.jmp, class, name)
        })?
    }

    #[inline]
    fn cached_class_constant_value(
        scope: Option<crate::class::ClassId>,
        class: &crate::class::ClassEntry,
        index: usize,
    ) -> Option<Zval> {
        if index & ENUM_CASE_INDEX != 0 {
            let cases = class.enum_cases.borrow();
            return cases
                .get_index(index & !ENUM_CASE_INDEX)
                .map(|(_, value)| value.clone());
        }
        let (_, constant) = class.consts.get_index(index)?;
        Self::direct_constant_access(scope, constant).then(|| constant.value.borrow().clone())
    }

    #[inline]
    fn direct_constant_access(
        scope: Option<crate::class::ClassId>,
        constant: &crate::class::ClassConst,
    ) -> bool {
        use crate::func::acc;
        if constant.flags & (acc::PRIVATE | acc::PROTECTED) == 0 {
            return true;
        }
        let Some(scope) = scope else {
            return false;
        };
        if scope == constant.ce {
            return true;
        }
        if constant.flags & acc::PROTECTED != 0 {
            return crate::class::query_class_by_id(scope, |scope| {
                crate::class::query_class_by_id(constant.ce, |decl| {
                    scope.instance_of(decl) || decl.instance_of(scope)
                })
                .unwrap_or(false)
            })
            .unwrap_or(false);
        }
        false
    }

    fn cache_class_constant(
        oa: &OpArray,
        scope: Option<crate::class::ClassId>,
        site: u32,
        class: &crate::class::ClassEntry,
        name: &[u8],
    ) -> Option<Zval> {
        // Late static calls can cycle through more classes than the site
        // holds. An inherited or overridden declaration often keeps its
        // ordinal. Treat it only as a hint in the new class, checking both
        // the key and the declaration before publishing a value.
        let hint = oa
            .class_constant_cache
            .get_named(site)
            .and_then(|(_, index)| {
                let (key, constant) = class.consts.get_index(index)?;
                (key.as_bytes() == name).then_some((index, key, constant))
            });
        let (index, _, constant) = hint.or_else(|| class.consts.get_full(name))?;
        if class.is_trait()
            || !constant.attrs.is_empty()
            || !Self::direct_constant_access(scope, constant)
        {
            return None;
        }
        let (index, value) = if constant.flags & crate::func::acc::CASE != 0 {
            if constant.ce != class.id || (class.enum_backing != 0 && !class.backed_ok.get()) {
                return None;
            }
            let cases = class.enum_cases.borrow();
            let (index, _, value) = cases.get_full(name)?;
            (index | ENUM_CASE_INDEX, value.clone())
        } else {
            let value = constant.value.borrow();
            if value.is_undef() {
                return None;
            }
            (index, value.clone())
        };
        let is_public =
            constant.flags & (crate::func::acc::PRIVATE | crate::func::acc::PROTECTED) == 0;
        let cached_scope = if is_public { None } else { scope };
        // A literal class name binds once after a successful linked lookup.
        // Preload clears this index and cached value before carrying bytecode
        // into another request.
        oa.class_constant_cache.insert(site, class.id, index);
        oa.class_constant_cache
            .insert_const_value(site, class.id, cached_scope, value.clone());
        Some(value)
    }

    pub(super) fn op_fetch_class_name(&mut self, fi: usize, op: &Op) {
        match op.op1 {
            Operand::Unused => {
                let ce = match op.ext {
                    fetch_class::SELF => self.frames[fi].scope_entry(),
                    fetch_class::PARENT => {
                        match self.frames[fi].scope_entry() {
                            Some(s) => match s.parent.clone() {
                                Some(p) => Some(p),
                                None => {
                                    self.plain_error("Cannot use \"parent\" when current class scope has no parent");
                                    return;
                                }
                            },
                            None => None,
                        }
                    }
                    _ => self.frames[fi].called_scope_entry(),
                };
                match ce {
                    Some(c) => self.set(fi, op.result, Zval::Str(c.name.clone())),
                    None => {
                        let w = match op.ext {
                            fetch_class::SELF => "self",
                            fetch_class::PARENT => "parent",
                            _ => "static",
                        };
                        self.plain_error(format!("Cannot use \"{w}\" in the global scope"));
                    }
                }
            }
            o => {
                let v = self.rd(fi, o);
                match v {
                    Zval::Obj(ob) => self.set(fi, op.result, Zval::Str(ob.class_name().clone())),
                    other => {
                        self.type_error(format!("Cannot use \"::class\" on {}", other.value_name()))
                    }
                }
            }
        }
    }

    pub(crate) fn instanceof_target(
        &mut self,
        fi: usize,
        o: Operand,
        ext: u32,
    ) -> Option<Rc<crate::class::ClassEntry>> {
        match (o, ext) {
            (Operand::Unused, fetch_class::SELF) => match self.frames[fi].scope_entry() {
                Some(s) => Some(s),
                None => {
                    self.plain_error("Cannot access \"self\" when no class scope is active");
                    None
                }
            },
            (Operand::Unused, fetch_class::PARENT) => match self.frames[fi].scope_entry() {
                Some(s) => match s.parent.clone() {
                    Some(p) => Some(p),
                    None => {
                        self.plain_error(
                            "Cannot access \"parent\" when current class scope has no parent",
                        );
                        None
                    }
                },
                None => {
                    self.plain_error("Cannot access \"parent\" when no class scope is active");
                    None
                }
            },
            (Operand::Unused, _) => match self.frames[fi].called_scope_entry() {
                Some(s) => Some(s),
                None => {
                    self.plain_error("Cannot access \"static\" when no class scope is active");
                    None
                }
            },
            (Operand::Const(i), _) => {
                let n = self.lit(fi, i);
                match n {
                    Zval::Str(s) => self.find_class_noload(&s),
                    _ => None,
                }
            }
            (o, _) => {
                let v = self.rd(fi, o);
                // NEW / INIT_STATIC_METHOD_CALL / FETCH_CLASS
                // all re-check EG(exception) after reading the operand: an
                // undefined CV whose error handler threw wins over "Class name
                // must be a valid object or a string"
                if self.exception.is_some() {
                    return None;
                }
                match v {
                    Zval::Obj(ob) => Some(ob.ce().clone()),
                    Zval::Str(s) => self.find_class_noload(&s),
                    _ => {
                        self.plain_error("Class name must be a valid object or a string");
                        None
                    }
                }
            }
        }
    }
}

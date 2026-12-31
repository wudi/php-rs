//! Immutable native declarations. No PHP values are shared between requests.

use crate::compile::ClassDeclRef;
use crate::func::{BuiltinFn, FuncBody, FuncRef};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// A PHP declaration without an opening tag, containing one empty function.
/// Namespace and import declarations are allowed; executable statements are not.
#[derive(Clone, Copy)]
pub struct FunctionDefinition {
    pub name: &'static str,
    pub declaration: &'static str,
    pub handler: BuiltinFn,
}

/// One class, interface, trait or enum declaration without an opening tag.
/// Concrete methods have empty bodies and a matching native handler. The
/// immutable handler table also supplies allocation and inheritance policy.
#[derive(Clone, Copy)]
pub struct ClassDefinition {
    pub name: &'static str,
    pub declaration: &'static str,
    pub handlers: &'static crate::builtins::BuiltinClass,
    /// None permits ordinary property cloning only when there is no native
    /// payload. A class allocating native data must opt in to native cloning.
    pub clone: Option<fn(&mut Vm, &crate::object::ZObj) -> Option<crate::object::Extra>>,
}

pub(crate) fn compile_class(definition: ClassDefinition) -> Result<ClassDeclRef, String> {
    use php_ast::{Member, StmtKind};
    fn only_declarations(statements: &[php_ast::Stmt]) -> bool {
        statements.iter().all(|statement| match &statement.kind {
            StmtKind::Class(class) => class.members.iter().all(|member| match member {
                Member::Method(method) => method.body.as_ref().is_none_or(Vec::is_empty),
                Member::Properties { props, .. } => {
                    props.iter().all(|property| property.hooks.is_none())
                }
                _ => true,
            }),
            StmtKind::Namespace { body, .. } => {
                body.as_ref().is_none_or(|body| only_declarations(body))
            }
            StmtKind::Use(_) | StmtKind::Nop => true,
            _ => false,
        })
    }
    let mut source = b"<?php ".to_vec();
    source.extend_from_slice(definition.declaration.as_bytes());
    let program = php_parser::parse(&source).map_err(|error| error.message)?;
    if !only_declarations(&program) {
        return Err(
            "expected one native class declaration with empty methods and no property hooks".into(),
        );
    }
    let (compiled, warnings) =
        crate::compile::compile(&crate::vm::StubEnv, &program, b"", &source, false, true)
            .map_err(|error| error.msg)?;
    let classes: Vec<_> = compiled
        .classes
        .iter()
        .chain(compiled.main.classes.iter())
        .collect();
    if !warnings.is_empty()
        || classes.len() != 1
        || !compiled.functions.is_empty()
        || !compiled.main.funcs.is_empty()
    {
        return Err("expected exactly one class declaration without compile warnings".into());
    }
    let mut class = (**classes[0]).clone();
    if class.name.as_bytes() != definition.name.as_bytes()
        || definition.handlers.name.as_bytes() != class.name.to_ascii_lowercase().as_bytes()
    {
        return Err("class declaration and handler names do not match the registered name".into());
    }
    let handlers = definition.handlers.methods;
    for (index, &(name, _)) in handlers.iter().enumerate() {
        if name.is_empty()
            || name
                .bytes()
                .any(|byte| byte.is_ascii_uppercase() || byte == 0)
            || handlers[..index]
                .iter()
                .any(|(previous, _)| *previous == name)
            || !class.methods.iter().any(|method| {
                !method.is_abstract()
                    && method.name.as_bytes().eq_ignore_ascii_case(name.as_bytes())
            })
        {
            return Err(format!(
                "invalid, duplicate or undeclared native method {name:?}"
            ));
        }
    }
    for method in &mut class.methods {
        let method = FuncRef::make_mut(method);
        if !method.is_abstract() {
            let Some((_, handler)) = handlers
                .iter()
                .find(|(name, _)| method.name.as_bytes().eq_ignore_ascii_case(name.as_bytes()))
            else {
                return Err(format!(
                    "missing native handler for {}",
                    method.name.c_str()
                ));
            };
            method.body = FuncBody::Builtin(*handler);
        }
        prepare_signature(method);
        method.line_start = 0;
        method.line_end = 0;
    }
    class.flags |= crate::class::cflags::INTERNAL;
    if definition.declaration.contains("@not-serializable") {
        class.flags |= crate::class::cflags::NOT_SERIALIZABLE;
    }
    if definition.declaration.contains("@strict-properties") {
        class.flags |= crate::class::cflags::NO_DYNAMIC_PROPERTIES;
    }
    Ok(ClassDeclRef::new(class))
}

#[derive(Clone, Copy, Debug)]
pub enum ConstantKey {
    Integer(i64),
    Bytes(&'static [u8]),
}

#[derive(Clone, Copy, Debug)]
pub struct ConstantArrayItem {
    pub key: Option<ConstantKey>,
    pub value: ConstantValue,
}

#[derive(Clone, Copy, Debug)]
pub enum ConstantValue {
    Null,
    Bool(bool),
    Integer(i64),
    Float(f64),
    Bytes(&'static [u8]),
    /// A string resolved once at installation, such as a library version.
    ComputedBytes(fn() -> &'static [u8]),
    Array(&'static [ConstantArrayItem]),
}

/// Marks one of a module's constants deprecated. Empty strings omit that
/// part of the diagnostic.
#[derive(Clone, Copy, Debug)]
pub struct ConstantDeprecation {
    pub name: &'static str,
    pub since: &'static str,
    pub message: &'static str,
}

impl ConstantDeprecation {
    pub(crate) fn attribute(self) -> crate::func::AttrDecl {
        let args = [("since", self.since), ("message", self.message)]
            .into_iter()
            .filter(|(_, value)| !value.is_empty())
            .map(|(key, value)| {
                (
                    Some(ZStr::from(key)),
                    crate::constexpr::CExpr::Lit(Zval::Str(ZStr::from(value))),
                )
            })
            .collect();
        crate::func::AttrDecl {
            name: ZStr::from("Deprecated"),
            args,
            line: 0,
            strict_types: false,
            validation_error: None,
        }
    }
}

impl ConstantValue {
    pub(crate) fn instantiate(self) -> Zval {
        match self {
            Self::Null => Zval::Null,
            Self::Bool(value) => Zval::Bool(value),
            Self::Integer(value) => Zval::Long(value),
            Self::Float(value) => Zval::Double(value),
            Self::Bytes(value) => Zval::Str(ZStr::from_slice(value)),
            Self::ComputedBytes(value) => Zval::Str(ZStr::from_slice(value())),
            Self::Array(items) => {
                let mut array = crate::array::ZArray::new();
                for item in items {
                    let value = item.value.instantiate();
                    match item.key {
                        None => {
                            array.push(value);
                        }
                        Some(ConstantKey::Integer(key)) => {
                            array.set(crate::array::Key::Int(key), value);
                        }
                        Some(ConstantKey::Bytes(key)) => {
                            array.set(crate::array::Key::from_bytes(key), value);
                        }
                    }
                }
                Zval::arr(array)
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ConstantDefinition {
    pub name: &'static str,
    pub value: ConstantValue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IniAccess(u8);
impl IniAccess {
    pub const USER: Self = Self(1);
    pub const PER_DIRECTORY: Self = Self(2);
    pub const SYSTEM: Self = Self(4);
    pub const ALL: Self = Self(7);
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
    pub const fn bits(self) -> u8 {
        self.0
    }
    pub(crate) fn user(self) -> bool {
        self.0 & 1 != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IniStage {
    Startup,
    Runtime,
    Restore,
    Shutdown,
}

/// Called before storing a new value, without a borrowed INI table. Runtime
/// rejection leaves the old value intact, including a rejected runtime restore.
/// Shutdown restores the master even on rejection, as restore_ini_entry_cb does.
pub type IniModify = fn(&mut Vm, &'static str, Option<&[u8]>, IniStage) -> bool;

#[derive(Clone, Copy)]
pub struct IniDefinition {
    pub name: &'static str,
    pub default: Option<&'static [u8]>,
    pub access: IniAccess,
    pub on_modify: Option<IniModify>,
}

pub(crate) fn constant_key(name: &[u8]) -> Vec<u8> {
    match name.iter().rposition(|&byte| byte == b'\\') {
        None => name.to_vec(),
        Some(index) => {
            let mut key = name[..index].to_ascii_lowercase();
            key.extend_from_slice(&name[index..]);
            key
        }
    }
}

pub(crate) fn compile_function(definition: FunctionDefinition) -> Result<FuncRef, String> {
    use php_ast::StmtKind;
    fn only_declarations(statements: &[php_ast::Stmt]) -> bool {
        statements.iter().all(|statement| match &statement.kind {
            StmtKind::Function(function) => function.body.is_empty(),
            StmtKind::Namespace { body, .. } => {
                body.as_ref().is_none_or(|body| only_declarations(body))
            }
            StmtKind::Use(_) | StmtKind::Nop => true,
            _ => false,
        })
    }
    let mut source = b"<?php ".to_vec();
    source.extend_from_slice(definition.declaration.as_bytes());
    let program = php_parser::parse(&source).map_err(|error| error.message)?;
    if !only_declarations(&program) {
        return Err("expected one empty function declaration".into());
    }
    let (compiled, warnings) =
        crate::compile::compile(&crate::vm::StubEnv, &program, b"", &source, false, true)
            .map_err(|error| error.msg)?;
    if !warnings.is_empty() {
        return Err("native signature emits compile warnings".into());
    }
    let functions: Vec<_> = compiled
        .functions
        .iter()
        .chain(compiled.main.funcs.iter())
        .collect();
    if functions.len() != 1 || !compiled.classes.is_empty() {
        return Err("expected exactly one function declaration".into());
    }
    let mut function = (**functions[0]).clone();
    if function.name.as_bytes() != definition.name.as_bytes() {
        return Err("function declaration name does not match its registered name".into());
    }
    function.body = FuncBody::Builtin(definition.handler);
    function.line_start = 0;
    function.line_end = 0;
    prepare_signature(&mut function);
    Ok(FuncRef::new(function))
}

fn prepare_signature(function: &mut crate::func::Func) {
    if function.doc.as_ref().is_some_and(|doc| {
        doc.as_bytes()
            .windows(b"@tentative-return-type".len())
            .any(|text| text == b"@tentative-return-type")
    }) {
        function.flags |= crate::func::acc::TENTATIVE_RETURN_TYPE;
    }
    for parameter in &mut function.params {
        // Native arginfo without a default has no reflective value.
        if parameter.default_text.as_deref() == Some(r"\UNKNOWN") {
            parameter.default_text = Some("UNKNOWN".into());
        }
        if let Some(ty) = &mut parameter.ty {
            crate::builtins::declarations::expand_internal_type(ty);
        }
    }
    if let Some(ty) = &mut function.ret_type {
        crate::builtins::declarations::expand_internal_type(ty);
    }
}

#[derive(Default)]
pub(crate) struct IniState {
    pub masters: std::collections::HashMap<&'static str, Option<ZStr>>,
    pub modified: Vec<&'static str>,
    pub updating: Vec<&'static str>,
    pub closed: bool,
}

pub(crate) fn modify_ini(
    vm: &mut Vm,
    definition: IniDefinition,
    value: Option<ZStr>,
    stage: IniStage,
) -> bool {
    if vm.native_ini.updating.contains(&definition.name)
        || (vm.native_ini.closed && matches!(stage, IniStage::Startup | IniStage::Runtime))
    {
        return false;
    }
    vm.native_ini.updating.push(definition.name);
    let accepted = definition.on_modify.is_none_or(|callback| {
        callback(
            vm,
            definition.name,
            value.as_ref().map(|value| value.as_bytes()),
            stage,
        )
    });
    vm.native_ini.updating.pop();
    if stage != IniStage::Shutdown
        && (!accepted || vm.exception.is_some() || vm.bailout || vm.exiting || vm.native_ini.closed)
    {
        return false;
    }
    if stage == IniStage::Runtime && !vm.native_ini.modified.contains(&definition.name) {
        vm.native_ini.modified.push(definition.name);
    }
    if stage == IniStage::Startup {
        vm.native_ini.masters.insert(definition.name, value.clone());
    }
    if stage == IniStage::Restore {
        vm.native_ini
            .modified
            .retain(|name| *name != definition.name);
    }
    match value {
        Some(value) => {
            vm.ini.insert(ZStr::from(definition.name), value);
        }
        None => {
            vm.ini.remove(definition.name.as_bytes());
        }
    }
    true
}

pub(crate) fn validate_constant(value: ConstantValue) -> Result<(), String> {
    fn visit(value: ConstantValue, path: &mut Vec<(usize, usize)>) -> Result<(), String> {
        if let ConstantValue::Array(items) = value {
            let address = (items.as_ptr() as usize, items.len());
            if path.len() >= 256 || (!items.is_empty() && path.contains(&address)) {
                return Err("native constant array is cyclic or exceeds 256 levels".into());
            }
            path.push(address);
            for item in items {
                visit(item.value, path)?;
            }
            path.pop();
            let mut next = 0i64;
            let mut exhausted = false;
            for item in items {
                let key = match item.key {
                    Some(ConstantKey::Integer(key)) => Some(key),
                    Some(ConstantKey::Bytes(key)) => crate::array::numeric_key(key),
                    None if exhausted => {
                        return Err(
                            "native constant array cannot append after the maximum integer key"
                                .into(),
                        );
                    }
                    None => Some(next),
                };
                if let Some(key) = key
                    && key >= next
                {
                    match key.checked_add(1) {
                        Some(key) => next = key,
                        None => exhausted = true,
                    }
                }
            }
        }
        Ok(())
    }
    visit(value, &mut Vec::new())
}

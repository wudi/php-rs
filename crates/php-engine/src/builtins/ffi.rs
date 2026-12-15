//! CData allocations and typed views over native-endian bytes.
#[path = "ffi_declarations.rs"]
mod declarations;
#[path = "ffi_memory.rs"]
mod memory;
#[path = "ffi_native.rs"]
mod native;
#[path = "ffi_types.rs"]
mod types;
pub(super) use declarations::BIGGEST_ALIGNMENT;

use super::{BuiltinClass, arg, has_arg};
use crate::args::Arguments as CallArgs;
use crate::{
    array::{Key, ZArray},
    object::{Extra, ZObj},
    opcode::Opcode,
    vm::Vm,
    zval::{ZStr, Zval},
};
use memory::{Address, Block};
use std::{
    collections::{HashMap, hash_map::Entry},
    ffi::{CString, OsStr},
    os::unix::ffi::OsStrExt,
    path::Path,
    ptr::NonNull,
};
use types::{ArrayExtent, BitField, Enumeration, Field, Kind, Record, Scalar, Type};

#[derive(Default)]
pub(crate) struct State {
    memory: memory::State,
    scopes: HashMap<String, native::Scope>,
    // libffi stores addresses into these callbacks across vector growth.
    #[allow(clippy::vec_box)]
    callbacks: Vec<Box<native::Callback>>,
}

impl State {
    pub(crate) fn release_callbacks(&mut self) {
        self.callbacks.clear();
    }
}

pub(crate) fn write_through_hook(vm: &mut Vm, bytes: &[u8]) -> bool {
    native::write_through_hook(vm, bytes)
}

#[derive(Clone)]
struct CData {
    address: Address,
    ty: Type,
    owns: bool,
    retained: Option<Address>,
    bits: Option<BitField>,
}

crate::native_leaf!(
    CData,
    CData {
        address: _,
        ty: _,
        owns: _,
        retained: _,
        bits: _
    }
);

fn native_object<T: crate::object::NativeData>(vm: &mut Vm, class: &[u8], data: T) -> Zval {
    let Some(ce) = vm.find_class(class) else {
        return Zval::Null;
    };
    let object = vm.instantiate_raw(&ce);
    *object.extra.borrow_mut() = Extra::Native(Box::new(data));
    Zval::Obj(object)
}

fn object(vm: &mut Vm, data: CData) -> Zval {
    native_object(vm, b"FFI\\CData", data)
}

fn type_object(vm: &mut Vm, ty: Type) -> Zval {
    native_object(vm, b"FFI\\CType", ty)
}

fn data(value: &Zval) -> Option<CData> {
    let Zval::Obj(object) = value else {
        return None;
    };
    if object.ce().lcname.as_bytes() != b"ffi\\cdata" {
        return None;
    }
    object_data(object)
}

fn object_data(object: &ZObj) -> Option<CData> {
    object.native(|data: &mut CData| data.clone())
}

/// `zend_ffi_cdata_clone_obj`: copy the bytes into a new owned allocation.
pub(crate) fn clone_cdata(vm: &mut Vm, object: &ZObj) -> Option<Extra> {
    let Some(data) = object_data(object) else {
        return Some(Extra::None);
    };
    if data.address.freed() {
        error(vm, "Use after free()");
        return None;
    }
    let size = data.ty.size();
    let Some(address) = Address::allocate(size, false) else {
        error(vm, "Unable to allocate C data");
        return None;
    };
    if let Some(block) = data.address.snapshot(size) {
        address.copy_from(&block);
    }
    Some(Extra::Native(Box::new(CData {
        address,
        ty: data.ty,
        owns: true,
        retained: data.retained,
        bits: data.bits,
    })))
}

pub(crate) fn iteration_len(vm: &mut Vm, object: &ZObj) -> Option<usize> {
    if let Some(data) = object_data(object)
        && let Kind::Array(_, len) = &*data.ty.0
    {
        return Some(len.length());
    }
    error(vm, "Attempt to iterate on non C array");
    None
}

pub(crate) fn iteration_value(vm: &mut Vm, array: &ZObj, index: i64, by_ref: bool) -> Option<Zval> {
    let element = match object_data(array)?.index(index, "Attempt to iterate on non C array") {
        Ok(element) => element,
        Err(reason) => {
            error(vm, reason);
            return None;
        }
    };
    Some(if by_ref {
        Zval::Ref(crate::zval::ZRef::new(object(vm, element)))
    } else {
        element.read(vm)
    })
}

fn native_type(value: &Zval) -> Option<Type> {
    let Zval::Obj(object) = value else {
        return None;
    };
    object.native(|ty: &mut Type| ty.clone())
}

fn data_type(value: &Zval) -> Option<Type> {
    native_type(value).or_else(|| data(value).map(|data| data.ty))
}

fn error(vm: &mut Vm, message: impl AsRef<str>) -> Zval {
    vm.throw_error("FFI\\Exception", message);
    Zval::Null
}

fn api_allowed(vm: &mut Vm) -> bool {
    let value = vm
        .ini
        .get(b"ffi.enable".as_slice())
        .map_or_else(|| "preload".into(), |value| value.to_string_lossy());
    let allowed = if value.eq_ignore_ascii_case("preload") {
        vm.sapi_name == "cli"
    } else {
        super::phpinfo::ini_parse_bool(&value)
    };
    if !allowed {
        error(
            vm,
            "FFI API is restricted by \"ffi.enable\" configuration directive",
        );
    }
    allowed
}

fn parse_type(vm: &mut Vm, value: &Zval) -> Option<Type> {
    if let Some(ty) = native_type(value) {
        return Some(ty);
    }
    let bytes = vm.zval_to_bytes_silent(value);
    let scope = vm
        .this()
        .and_then(|object| object.native(|scope: &mut native::Scope| scope.declarations.clone()))
        .unwrap_or_default();
    match declarations::parse_type(&String::from_utf8_lossy(&bytes), scope) {
        Ok(ty) => Some(ty),
        Err(message) => {
            vm.throw_error("FFI\\ParserException", message);
            None
        }
    }
}

fn static_allowed(vm: &mut Vm, name: &str) -> bool {
    if !api_allowed(vm) {
        return false;
    }
    if vm.this().is_none() {
        vm.deprecated(format!("Calling FFI::{name}() statically is deprecated"));
    }
    vm.exception.is_none()
}

fn cdef(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !api_allowed(vm) {
        return Zval::Null;
    }
    let code = vm.zval_to_bytes_silent(&arg(args, 0));
    let file = match arg(args, 1) {
        Zval::Str(path) => Some(path),
        _ => None,
    };
    match declarations::parse_declarations(&String::from_utf8_lossy(&code)) {
        Ok(scope) => match native::Scope::bind(scope, file.as_ref().map(|file| file.as_bytes())) {
            Ok(scope) => native_object(vm, b"FFI", scope),
            Err(message) => error(vm, message.to_string()),
        },
        Err(message) => {
            vm.throw_error("FFI\\ParserException", message);
            Zval::Null
        }
    }
}

fn load(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !api_allowed(vm) {
        return Zval::Null;
    }
    let file = vm.zval_to_bytes_silent(&arg(args, 0));
    let filename = String::from_utf8_lossy(&file);
    match load_header(&file, &vm.cwd) {
        Ok((_, scope)) => native_object(vm, b"FFI", scope),
        Err(HeaderError::File(reason)) => {
            error(vm, format!("Failed loading '{filename}', {reason}"))
        }
        Err(HeaderError::Bind(reason)) => error(vm, reason.to_string()),
        Err(HeaderError::Parse(message)) => {
            vm.throw_error("FFI\\ParserException", message);
            Zval::Null
        }
    }
}

enum HeaderError {
    File(String),
    Parse(String),
    Bind(native::BindError),
}

fn skip_header_trivia(mut code: &str, newline: bool) -> &str {
    loop {
        code = code.trim_start_matches(|c: char| {
            matches!(c, ' ' | '\t') || (newline && c.is_ascii_whitespace())
        });
        if let Some(comment) = code.strip_prefix("/*") {
            code = comment.split_once("*/").map_or("", |(_, rest)| rest);
        } else if newline && code.starts_with("//") {
            code = code.find(['\r', '\n']).map_or("", |end| &code[end..]);
        } else {
            return code;
        }
    }
}

fn load_header(file: &[u8], cwd: &ZStr) -> Result<(String, native::Scope), HeaderError> {
    let path = Path::new(OsStr::from_bytes(cwd.as_bytes())).join(OsStr::from_bytes(file));
    match path.metadata() {
        Ok(metadata) if !metadata.is_file() => {
            return Err(HeaderError::File("not a regular file".into()));
        }
        Err(_) => return Err(HeaderError::File("file doesn't exist".into())),
        _ => {}
    }
    let contents = std::fs::read(path).map_err(|_| HeaderError::File("cannot read_file".into()))?;
    let contents = String::from_utf8_lossy(&contents);
    let mut code = skip_header_trivia(&contents, true);
    let mut library = None;
    let mut name = None;
    while let Some(define) = code.strip_prefix("#define") {
        let define = skip_header_trivia(define, false);
        let (directive, value, target) = if let Some(value) = define.strip_prefix("FFI_SCOPE") {
            ("FFI_SCOPE", value, &mut name)
        } else if let Some(value) = define.strip_prefix("FFI_LIB") {
            ("FFI_LIB", value, &mut library)
        } else {
            let end = define.find(['\r', '\n']).unwrap_or(define.len());
            code = skip_header_trivia(&define[end..], true);
            continue;
        };
        let value = skip_header_trivia(value, false);
        let Some(value) = value.strip_prefix('"') else {
            return Err(HeaderError::File(format!("bad {directive} define")));
        };
        if target.is_some() {
            return Err(HeaderError::File(format!("{directive} defined twice")));
        }
        let (value, rest) = value
            .split_once('"')
            .filter(|(value, _)| value.bytes().all(|byte| byte > b' '))
            .ok_or_else(|| HeaderError::File(format!("bad {directive} define")))?;
        *target = Some(value);
        code = skip_header_trivia(rest, true);
    }
    let declarations = declarations::parse_declarations(code).map_err(HeaderError::Parse)?;
    let scope =
        native::Scope::bind(declarations, library.map(str::as_bytes)).map_err(HeaderError::Bind)?;
    Ok((name.unwrap_or("C").to_owned(), scope))
}

fn scope(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !api_allowed(vm) {
        return Zval::Null;
    }
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let name = String::from_utf8_lossy(&name);
    match vm
        .ext
        .ffi
        .as_ref()
        .and_then(|f| f.scopes.get(name.as_ref()))
        .cloned()
    {
        Some(scope) => native_object(vm, b"FFI", scope),
        None => error(vm, format!("Failed loading scope '{name}'")),
    }
}

fn preload_header(vm: &mut Vm, file: &[u8]) -> Result<(), String> {
    let filename = String::from_utf8_lossy(file);
    let (name, scope) = load_header(file, &vm.cwd).map_err(|error| match error {
        HeaderError::File(reason) if reason == "cannot read_file" => {
            format!("FFI: Failed pre-loading '{filename}', {reason}")
        }
        HeaderError::File(reason) => format!("FFI: failed pre-loading '{filename}', {reason}"),
        HeaderError::Parse(message) => {
            vm.error_at(
                crate::vm::E::WARNING,
                &format!("FFI Parser: {message}"),
                ZStr::from("Unknown"),
                0,
            );
            format!("FFI: failed pre-loading '{filename}'")
        }
        HeaderError::Bind(native::BindError::Library { filename, .. }) => {
            format!("FFI: Failed pre-loading '{filename}'")
        }
        HeaderError::Bind(native::BindError::Function(name)) => {
            format!("failed pre-loading '{filename}', cannot resolve C function '{name}'")
        }
        HeaderError::Bind(native::BindError::Variable(name)) => {
            format!("FFI: failed pre-loading '{filename}', cannot resolve C variable '{name}'")
        }
    })?;
    match vm.ext.ffi_mut().scopes.entry(name) {
        Entry::Vacant(entry) => {
            entry.insert(scope);
        }
        Entry::Occupied(mut entry) => {
            entry.get_mut().merge(scope).map_err(|name| {
                format!("FFI: failed pre-loading '{filename}', redefinition of '{name}'")
            })?;
        }
    }
    Ok(())
}

fn preload(vm: &mut Vm, files: &ZStr) -> Result<(), String> {
    for file in files
        .as_bytes()
        .split(|&byte| byte == b':')
        .filter(|file| !file.is_empty())
    {
        if file.iter().any(|byte| matches!(byte, b'*' | b'?' | b'[')) {
            if let Ok(pattern) = CString::new(file) {
                for path in crate::glob::expand(vm.cwd.as_bytes(), &pattern, 0).unwrap_or_default()
                {
                    preload_header(vm, &path)?;
                }
            }
        } else {
            preload_header(vm, file)?;
        }
    }
    Ok(())
}

pub(super) fn rinit(vm: &mut Vm) {
    let Some(files) = vm.ini.get(b"ffi.preload".as_slice()).cloned() else {
        return;
    };
    if let Err(message) = preload(vm, &files) {
        let file = ZStr::from("Unknown");
        vm.error_at(crate::vm::E::WARNING, &message, file.clone(), 0);
        vm.error_at(
            crate::vm::E::CORE_ERROR,
            "Unable to start FFI module",
            file,
            0,
        );
        vm.exit_status = 254;
    }
}

pub(super) fn get_method(vm: &mut Vm, object: &ZObj, name: &ZStr) -> Option<crate::func::FuncRef> {
    let method = declared_method(object, name);
    if method.is_none() {
        error(
            vm,
            format!(
                "Attempt to call undefined C function '{}'",
                name.to_string_lossy()
            ),
        );
    }
    method
}

pub(crate) fn declared_method(object: &ZObj, name: &ZStr) -> Option<crate::func::FuncRef> {
    if object.ce().lcname.as_bytes() != b"ffi" {
        return None;
    }
    let text = name.to_string_lossy();
    if !object
        .native(|scope: &mut native::Scope| scope.has_function(&text))
        .unwrap_or(false)
    {
        return None;
    }
    Some(native_callable(object, name.clone(), native::call))
}

pub(crate) fn is_callable_pointer(object: &ZObj) -> bool {
    object.ce().lcname.as_bytes() == b"ffi\\cdata"
        && object
            .native(|data: &mut CData| data.function_type().is_some())
            .unwrap_or(false)
}

pub(crate) fn pointer_invoke_method(object: &ZObj) -> Option<crate::func::FuncRef> {
    is_callable_pointer(object)
        .then(|| native_callable(object, ZStr::from("__invoke"), native::call_pointer))
}

fn native_callable(
    object: &ZObj,
    name: ZStr,
    handler: crate::func::BuiltinFn,
) -> crate::func::FuncRef {
    use crate::func::{Func, FuncBody, FuncRef, ParamInfo, acc};
    let mut params = ParamInfo::new("args");
    params.variadic = true;
    FuncRef::new(Func {
        name,
        scope: Some(object.ce().id),
        flags: acc::PUBLIC | acc::VARIADIC,
        params: vec![params],
        required: 0,
        ret_type: None,
        body: FuncBody::Builtin(handler),
        attrs: Vec::new(),
        doc: None,
        line_start: 0,
        line_end: 0,
        trait_scope: None,
        hook: None,
        statics: Default::default(),
    })
}

fn new_data(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !static_allowed(vm, "new") {
        return Zval::Null;
    }
    let Some(ty) = parse_type(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    if ty.size() == 0 {
        return error(vm, "Cannot instantiate FFI\\CData of zero size");
    }
    let owns = !has_arg(args, 1) || vm.is_true(&arg(args, 1));
    let Some(address) = Address::allocate(ty.size(), !owns) else {
        return error(vm, "Unable to allocate C data");
    };
    if !owns {
        vm.ext.ffi_mut().memory.retain(&address);
    }
    object(
        vm,
        CData {
            address,
            ty,
            owns,
            retained: None,
            bits: None,
        },
    )
}

impl CData {
    fn view(address: Address, ty: Type) -> Self {
        Self {
            address,
            ty,
            owns: false,
            retained: None,
            bits: None,
        }
    }

    fn pointer(ty: Type, target: Option<Address>) -> Self {
        let address =
            Address::allocate(size_of::<usize>(), false).expect("pointer holder allocation");
        if let Some(target) = &target {
            address.set_pointer(Some(target));
        }
        Self {
            address,
            ty,
            owns: false,
            retained: target,
            bits: None,
        }
    }

    fn field_view(address: &Address, ty: &Type, field: &Field) -> Option<Self> {
        // Zend's bit-field helpers measure first_bit from the record base.
        // The layout offset is still used by CType reflection.
        let start_byte = field.bits.map_or(field.offset, |bits| bits.start / 8);
        let mut view = Self::view(
            address.shifted(1, start_byte)?,
            ty.child(&field.ty).with_const(ty.1),
        );
        view.bits = field.bits.map(|bits| BitField {
            start: bits.start % 8,
            width: bits.width,
        });
        Some(view)
    }

    fn pointer_type(&self) -> bool {
        matches!(&*self.ty.0, Kind::Pointer(_))
    }

    fn function_type(&self) -> Option<Type> {
        match &*self.ty.0 {
            Kind::Pointer(target) if matches!(&*target.0, Kind::Function(_)) => {
                Some(self.ty.child(target))
            }
            _ => None,
        }
    }

    fn pointer_target(&self) -> Option<Address> {
        if self.function_type().is_some() {
            native::function_target(&self.address)
        } else {
            self.address.pointer()
        }
    }

    fn element_type(&self) -> Option<Type> {
        match &*self.ty.0 {
            Kind::Array(element, _) | Kind::Pointer(element) => Some(self.ty.child(element)),
            _ => None,
        }
    }

    fn arithmetic_address(&self) -> Result<i64, &'static str> {
        if self.pointer_type()
            && self.address.read(size_of::<usize>(), |bytes| {
                bytes.iter().all(|&byte| byte == 0)
            }) == Some(true)
        {
            return Ok(0);
        }
        self.memory().map(|address| address.address_bits() as i64)
    }

    fn memory(&self) -> Result<Address, &'static str> {
        if self.address.freed() {
            return Err("Use after free()");
        }
        if !self.pointer_type() {
            return Ok(self.address.clone());
        }
        let pointer = self.pointer_target().ok_or("NULL pointer dereference")?;
        if pointer.freed() {
            return Err("Use after free()");
        }
        Ok(pointer)
    }

    fn property(&self, name: &ZStr, write: bool) -> Result<Self, String> {
        if self.address.freed() {
            return Err("Use after free()".into());
        }
        let ty = match &*self.ty.0 {
            Kind::Pointer(inner) => self.ty.child(inner),
            _ => self.ty.clone(),
        };
        let operation = if write { "assign" } else { "read" };
        match &*ty.0 {
            Kind::Scalar(_) | Kind::Enum(_) if !self.pointer_type() => {
                if name.as_bytes() == b"cdata" {
                    if write && self.ty.1 {
                        Err("Attempt to assign read-only location".into())
                    } else {
                        Ok(self.clone())
                    }
                } else if write {
                    Err("Only 'cdata' property may be set".into())
                } else {
                    Err("Only 'cdata' property may be read".into())
                }
            }
            Kind::Record(_) => {
                let address = self.memory()?;
                let field = ty
                    .record()
                    .and_then(|record| Record::field(&record.fields, name.as_bytes()))
                    .ok_or_else(|| {
                        format!(
                            "Attempt to {operation} undefined field '{}' of C struct/union",
                            name.to_string_lossy()
                        )
                    })?;
                if write && ty.1 {
                    return Err("Attempt to assign read-only location".into());
                }
                if write && field.ty.1 {
                    return Err(format!(
                        "Attempt to assign read-only field '{}'",
                        name.to_string_lossy()
                    ));
                }
                Self::field_view(&address, &ty, field)
                    .ok_or_else(|| "C field offset out of bounds".into())
            }
            _ => Err(format!(
                "Attempt to {operation} field '{}' of non C struct/union",
                name.to_string_lossy()
            )),
        }
    }

    fn check_size(&self, size: usize) -> bool {
        self.pointer_type() || size <= self.ty.size()
    }

    fn snapshot(&self, size: usize) -> Option<Block> {
        self.check_size(size)
            .then(|| self.memory().ok()?.snapshot(size))
            .flatten()
    }

    fn index(&self, i: i64, message: &'static str) -> Result<Self, &'static str> {
        let address = self.memory()?;
        let ty = match &*self.ty.0 {
            Kind::Array(element, extent) => {
                let length = extent.length();
                if usize::try_from(i).map_or(true, |i| length != 0 && i >= length) {
                    return Err("C array index out of bounds");
                }
                element
            }
            Kind::Pointer(element) => element,
            _ => return Err(message),
        };
        let ty = self.ty.child(ty);
        let address = address
            .shifted(i, ty.size())
            .ok_or("C array index out of bounds")?;
        if !address.unbounded()
            && address
                .remaining()
                .is_none_or(|remaining| remaining < ty.size())
        {
            return Err("C array index out of bounds");
        }
        let readonly = matches!(&*self.ty.0, Kind::Array(..)) && self.ty.1;
        Ok(Self::view(address, ty.with_const(readonly)))
    }

    fn scalar(&self) -> Option<Zval> {
        let scalar = self.ty.scalar()?;
        if let Some(bits) = self.bits {
            return self.address.read(bits.byte_len(), |bytes| {
                let value = ((bit_word(bytes) >> bits.start) & bits.mask()) as u64;
                let signed = matches!(
                    &*self.ty.0,
                    Kind::Scalar(Scalar::I8 | Scalar::I16 | Scalar::I32 | Scalar::I64)
                );
                let shift = if signed { 64 - bits.width } else { 0 };
                Zval::Long(((value << shift) as i64) >> shift)
            });
        }
        self.address.read(self.ty.size(), |bytes| {
            Some(match scalar {
                Scalar::Void => return None,
                Scalar::Char => Zval::Str(ZStr::from_slice(bytes)),
                Scalar::Bool => Zval::Bool(bytes[0] != 0),
                Scalar::I8 => Zval::Long(bytes[0] as i8 as i64),
                Scalar::U8 => Zval::Long(bytes[0] as i64),
                Scalar::I16 => Zval::Long(i16::from_ne_bytes(bytes.try_into().ok()?) as i64),
                Scalar::U16 => Zval::Long(u16::from_ne_bytes(bytes.try_into().ok()?) as i64),
                Scalar::I32 => Zval::Long(i32::from_ne_bytes(bytes.try_into().ok()?) as i64),
                Scalar::U32 => Zval::Long(u32::from_ne_bytes(bytes.try_into().ok()?) as i64),
                Scalar::I64 | Scalar::U64 => Zval::Long(i64::from_ne_bytes(bytes.try_into().ok()?)),
                Scalar::Float => Zval::Double(f32::from_ne_bytes(bytes.try_into().ok()?) as f64),
                Scalar::Double | Scalar::LongDouble => {
                    Zval::Double(f64::from_ne_bytes(bytes.try_into().ok()?))
                }
            })
        })?
    }

    fn read(&self, vm: &mut Vm) -> Zval {
        match &*self.ty.0 {
            Kind::Scalar(_) | Kind::Enum(_) => self.scalar().unwrap_or(Zval::Null),
            Kind::Pointer(_) => self.pointer_target().map_or(Zval::Null, |target| {
                object(vm, Self::pointer(self.ty.clone(), Some(target)))
            }),
            Kind::Array(..) | Kind::Record(_) | Kind::Function(_) => object(vm, self.clone()),
        }
    }

    fn put(&self, size: usize, write: impl FnOnce(&mut [u8])) -> bool {
        self.check_size(size) && self.memory().is_ok_and(|address| address.put(size, write))
    }

    fn write(&self, vm: &mut Vm, value: &Zval) -> bool {
        if self.address.freed() {
            error(vm, "Use after free()");
            return false;
        }
        if let Some(bits) = self.bits {
            let value = vm.to_long_cast(value) as u64;
            if vm.exception.is_some() {
                return false;
            }
            return self.address.put(bits.byte_len(), |bytes| {
                let mask = bits.mask();
                let word = (bit_word(bytes) & !(mask << bits.start))
                    | ((u128::from(value) & mask) << bits.start);
                bytes.copy_from_slice(&word.to_le_bytes()[..bytes.len()]);
            });
        }
        if let Kind::Pointer(target_type) = &*self.ty.0 {
            if value.is_null() {
                return self.address.set_pointer(None);
            }
            if matches!(&*target_type.0, Kind::Function(_)) && data(value).is_none() {
                return native::assign_callback(
                    vm,
                    &self.address,
                    &self.ty.child(target_type),
                    value,
                );
            }
            let Some(source) = data(value) else {
                return false;
            };
            let target_type = self.ty.child(target_type);
            let compatible = |ty: &Type| {
                &target_type == ty || matches!(&*target_type.0, Kind::Scalar(Scalar::Void))
            };
            let address = match &*source.ty.0 {
                Kind::Pointer(ty) if compatible(&source.ty.child(ty)) => source.pointer_target(),
                Kind::Pointer(_) => return false,
                _ => {
                    let from_array = matches!(&*source.ty.0, Kind::Array(ty, _) if compatible(&source.ty.child(ty)));
                    if !from_array && !compatible(&source.ty) {
                        return false;
                    }
                    if source.owns {
                        error(
                            vm,
                            if from_array {
                                "Attempt to perform assign of owned C pointer"
                            } else {
                                "Attempt to perform assign pointer to owned C data"
                            },
                        );
                        return false;
                    }
                    Some(source.address)
                }
            };
            return self.address.set_pointer(address.as_ref());
        }
        let size = self.ty.size();
        if let Some(source) = data(value).filter(|source| source.ty == self.ty)
            && let Some(block) = source.address.snapshot(size)
        {
            return self.address.copy_from(&block);
        }
        let mut bytes = [0; 8];
        match self.ty.scalar() {
            Some(Scalar::Char) => {
                let Some(v) = vm.to_zstr(value) else {
                    return false;
                };
                if v.len() == 1 {
                    bytes[0] = v.as_bytes()[0];
                } else {
                    return false;
                }
            }
            Some(Scalar::Bool) => bytes[0] = u8::from(vm.is_true(value)),
            Some(Scalar::Float) => {
                bytes[..4].copy_from_slice(&(vm.to_double_cast(value) as f32).to_ne_bytes())
            }
            Some(Scalar::Double | Scalar::LongDouble) if size == 8 => {
                bytes = vm.to_double_cast(value).to_ne_bytes()
            }
            Some(scalar) if !matches!(scalar, Scalar::Void | Scalar::LongDouble) => {
                let value = vm.to_long_cast(value);
                if vm.exception.is_some() {
                    return false;
                }
                match size {
                    1 => bytes[0] = value as u8,
                    2 => bytes[..2].copy_from_slice(&(value as i16).to_ne_bytes()),
                    4 => bytes[..4].copy_from_slice(&(value as i32).to_ne_bytes()),
                    8 => bytes = value.to_ne_bytes(),
                    _ => return false,
                }
            }
            _ => return false,
        }
        self.address
            .put(size, |slot| slot.copy_from_slice(&bytes[..size]))
    }
}

impl BitField {
    fn byte_len(self) -> usize {
        (self.start + usize::from(self.width)).div_ceil(8)
    }

    fn mask(self) -> u128 {
        (1_u128 << self.width) - 1
    }
}

fn bit_word(bytes: &[u8]) -> u128 {
    let mut word = [0; 16];
    word[..bytes.len()].copy_from_slice(bytes);
    u128::from_le_bytes(word)
}

fn assignment_error(vm: &mut Vm, target: &CData, value: &Zval) {
    if vm.exception.is_some() {
        return;
    }
    let name = target.ty.name();
    let source = if let Some(source) = data(value) {
        format!("type '{}'", source.ty.name())
    } else {
        format!("PHP '{}'", value.type_name())
    };
    error(
        vm,
        format!("Incompatible types when assigning to type '{name}' from {source}"),
    );
}

pub fn dim_read(vm: &mut Vm, object: &ZObj, index: &Zval) -> Option<Zval> {
    let data = object.native(|data: &mut CData| data.clone())?;
    let index = crate::vm::ops::to_long(index);
    Some(
        match data.index(index, "Attempt to read element of non C array") {
            Ok(element) => element.read(vm),
            Err(message) => error(vm, message),
        },
    )
}

pub fn dim_lvalue(vm: &mut Vm, receiver: &ZObj, index: Option<&Zval>) -> Option<Zval> {
    if receiver.ce().lcname.as_bytes() != b"ffi\\cdata" {
        return None;
    }
    let data = receiver.native(|data: &mut CData| data.clone())?;
    let Some(index) = index else {
        return Some(error(
            vm,
            "Cannot add next element to object of type FFI\\CData",
        ));
    };
    Some(
        match data.index(
            crate::vm::ops::to_long(index),
            "Attempt to read element of non C array",
        ) {
            Ok(element) => object(vm, element),
            Err(message) => error(vm, message),
        },
    )
}

pub fn dim_write(vm: &mut Vm, object: &ZObj, index: Option<&Zval>, value: &Zval) -> bool {
    let Some(data) = object.native(|data: &mut CData| data.clone()) else {
        return false;
    };
    if let Some(index) = index {
        match data.index(
            crate::vm::ops::to_long(index),
            "Attempt to assign element of non C array",
        ) {
            Ok(element) if element.ty.1 => {
                error(vm, "Attempt to assign read-only location");
            }
            Ok(element) if !element.write(vm, value) => assignment_error(vm, &element, value),
            Ok(_) => {}
            Err(message) => {
                error(vm, message);
            }
        }
    } else {
        error(vm, "Cannot add next element to object of type FFI\\CData");
    }
    true
}

fn scope_variable(scope: &ZObj, name: &ZStr) -> Option<CData> {
    let name = std::str::from_utf8(name.as_bytes()).ok()?;
    scope.native(|scope: &mut native::Scope| scope.variable(name))?
}

pub fn read_property(vm: &mut Vm, object: &ZObj, name: &ZStr) -> Option<Zval> {
    if object.ce().lcname.as_bytes() == b"ffi" {
        if let Some(variable) = scope_variable(object, name) {
            return Some(variable.read(vm));
        }
        if let Some(function) = object.native(|scope: &mut native::Scope| {
            let name = std::str::from_utf8(name.as_bytes()).ok()?;
            scope.function_value(name)
        })? {
            return Some(self::object(vm, function));
        }
        let symbol = object.native(|scope: &mut native::Scope| {
            std::str::from_utf8(name.as_bytes())
                .ok()
                .and_then(|name| scope.declarations.constant(name))
        })?;
        return Some(symbol.map_or_else(
            || {
                error(
                    vm,
                    format!(
                        "Attempt to read undefined C variable '{}'",
                        name.to_string_lossy()
                    ),
                )
            },
            Zval::Long,
        ));
    }
    if object.ce().lcname.as_bytes() != b"ffi\\cdata" {
        return None;
    }
    let data = object.native(|data: &mut CData| data.clone())?;
    Some(match data.property(name, false) {
        Ok(value) => value.read(vm),
        Err(message) => error(vm, message),
    })
}

pub fn property_lvalue(vm: &mut Vm, receiver: &ZObj, name: &ZStr) -> Option<Zval> {
    if receiver.ce().lcname.as_bytes() == b"ffi" {
        if let Some(variable) = scope_variable(receiver, name) {
            return Some(object(vm, variable));
        }
        return read_property(vm, receiver, name);
    }
    if receiver.ce().lcname.as_bytes() != b"ffi\\cdata" {
        return None;
    }
    let data = receiver.native(|data: &mut CData| data.clone())?;
    Some(match data.property(name, false) {
        Ok(value) if value.bits.is_some() => value.read(vm),
        Ok(value) => object(vm, value),
        Err(message) => error(vm, message),
    })
}

pub fn write_property(
    vm: &mut Vm,
    object: &ZObj,
    name: &ZStr,
    value: &Zval,
) -> Option<Option<Zval>> {
    if object.ce().lcname.as_bytes() == b"ffi" {
        let name_text = name.to_string_lossy();
        match scope_variable(object, name) {
            Some(variable) if variable.ty.1 => {
                error(
                    vm,
                    format!("Attempt to assign read-only C variable '{name_text}'"),
                );
            }
            Some(variable) => {
                if variable.write(vm, value) {
                    return Some(Some(value.clone()));
                }
                assignment_error(vm, &variable, value);
            }
            None => {
                error(
                    vm,
                    format!("Attempt to assign undefined C variable '{name_text}'"),
                );
            }
        }
        return Some(None);
    }
    if object.ce().lcname.as_bytes() != b"ffi\\cdata" {
        return None;
    }
    let Some(data) = object.native(|data: &mut CData| data.clone()) else {
        error(
            vm,
            format!(
                "Attempt to assign field '{}' to uninitialized FFI\\CData object",
                name.to_string_lossy()
            ),
        );
        return Some(None);
    };
    match data.property(name, true) {
        Ok(field) if field.write(vm, value) => return Some(Some(value.clone())),
        Ok(field) => assignment_error(vm, &field, value),
        Err(message) => {
            error(vm, message);
        }
    }
    Some(None)
}

pub fn object_cast_string(vm: &mut Vm, object: &ZObj) -> Option<Option<ZStr>> {
    if object.ce().lcname.as_bytes() != b"ffi\\cdata" {
        return None;
    }
    let data = object.native(|data: &mut CData| data.clone())?;
    let value = if data.pointer_type() && data.pointer_target().is_none() {
        Zval::Null
    } else {
        data.scalar()?
    };
    Some(Some(ZStr::from_slice(&vm.zval_to_bytes_silent(&value))))
}

pub fn count(vm: &mut Vm, object: &ZObj) -> Option<Option<i64>> {
    if object.ce().lcname.as_bytes() != b"ffi\\cdata" {
        return None;
    }
    let data = object.native(|data: &mut CData| data.clone())?;
    match &*data.ty.0 {
        Kind::Array(_, extent) => Some(Some(extent.length() as i64)),
        Kind::Pointer(_) | Kind::Record(_) => {
            error(vm, "Attempt to count() on non C array");
            Some(None)
        }
        Kind::Scalar(_) | Kind::Enum(_) | Kind::Function(_) => None,
    }
}

pub fn is_countable(object: &ZObj) -> bool {
    object.ce().lcname.as_bytes() == b"ffi\\cdata"
        && object
            .native(|data: &mut CData| {
                matches!(
                    &*data.ty.0,
                    Kind::Array(..) | Kind::Pointer(_) | Kind::Record(_)
                )
            })
            .unwrap_or(false)
}

pub fn operation(vm: &mut Vm, code: Opcode, a: &Zval, b: &Zval) -> Option<Zval> {
    let (left, shift, negative) = match code {
        Opcode::Add => match data(a) {
            Some(left) => (left, b, false),
            None => (data(b)?, a, false),
        },
        Opcode::Sub => (data(a)?, b, true),
        _ => return None,
    };
    let ty = left.element_type()?;
    if negative
        && let Some(right) = data(b)
        && let Some(right_element) = right.element_type()
        && ty.same_declaration_type(&right_element)
    {
        return Some(
            match left
                .arithmetic_address()
                .and_then(|a| right.arithmetic_address().map(|b| a.wrapping_sub(b)))
            {
                Ok(bytes) => match i64::try_from(ty.size())
                    .ok()
                    .and_then(|size| bytes.checked_div(size))
                {
                    Some(distance) => Zval::Long(distance),
                    None => error(
                        vm,
                        "Cannot subtract pointers to zero-sized or oversized C types",
                    ),
                },
                Err(message) => error(vm, message),
            },
        );
    }
    let shift = vm.to_long_cast(shift);
    if vm.exception.is_some() {
        return Some(Zval::Null);
    }
    let offset = (if negative {
        shift.checked_neg()
    } else {
        Some(shift)
    })
    .and_then(|shift| left.memory().ok()?.shifted(shift, ty.size()));
    Some(match offset {
        Some(address) => {
            let pointer_type = if left.pointer_type() {
                left.ty
            } else {
                ty.pointer()
            };
            object(vm, CData::pointer(pointer_type, Some(address)))
        }
        None => error(vm, "C array index out of bounds"),
    })
}

pub fn compare(vm: &mut Vm, left: &Zval, right: &Zval) -> Option<i32> {
    let is_ffi = |value: &Zval| match value.deref() {
        Zval::Obj(object) => object.ce().lcname.as_bytes() == b"ffi",
        _ => false,
    };
    if is_ffi(left) || is_ffi(right) {
        error(vm, "Cannot compare FFI objects");
        return Some(1);
    }
    let left = data(left)?;
    let right = data(right)?;
    if !left.pointer_type() || !right.pointer_type() {
        error(vm, "Comparison of incompatible C types");
        return Some(0);
    }
    let (Some(left), Some(right)) = (left.pointer_target(), right.pointer_target()) else {
        error(vm, "NULL pointer dereference");
        return Some(0);
    };
    Some(left.address_bits().cmp(&right.address_bits()) as i32)
}

pub(super) fn prefers_reference(method: &[u8], argument: usize) -> bool {
    match method {
        b"cast" => argument == 1,
        b"memcpy" | b"memcmp" => argument < 2,
        b"addr" | b"free" | b"sizeof" | b"alignof" | b"typeof" | b"isnull" | b"string"
        | b"memset" => argument == 0,
        _ => false,
    }
}

pub fn debug_name(object: &ZObj) -> Option<String> {
    match object.ce().lcname.as_bytes() {
        b"ffi\\cdata" => object.native(|data: &mut CData| format!("FFI\\CData:{}", data.ty.name())),
        b"ffi\\ctype" => object.native(|ty: &mut Type| format!("FFI\\CType:{}", ty.name())),
        _ => None,
    }
}

pub fn debug_props(vm: &mut Vm, object: &ZObj) -> Option<Vec<(Key, Zval, Option<String>)>> {
    if object.native(|_: &mut Type| ()).is_some() {
        return Some(Vec::new());
    }
    let data = object.native(|data: &mut CData| data.clone())?;
    if data.address.freed() {
        error(vm, "Use after free()");
        return Some(Vec::new());
    }
    Some(match &*data.ty.0 {
        Kind::Array(_, extent) => (0..extent.length())
            .map(|i| {
                (
                    Key::Int(i as i64),
                    data.index(i as i64, "").map_or(Zval::Null, |d| d.read(vm)),
                    None,
                )
            })
            .collect(),
        Kind::Pointer(_) => vec![(
            Key::Int(0),
            data.index(0, "").map_or(Zval::Null, |d| d.read(vm)),
            None,
        )],
        Kind::Scalar(_) | Kind::Enum(_) => vec![(
            Key::from_bytes(b"cdata"),
            data.scalar().unwrap_or(Zval::Null),
            None,
        )],
        Kind::Record(_) => {
            let is_union = data.ty.record().is_some_and(|record| record.union);
            data.ty
                .record()
                .into_iter()
                .flat_map(|record| &record.fields)
                .filter(|field| !field.name.is_empty())
                .map(|field| {
                    let value = if is_union && matches!(&*field.ty.0, Kind::Pointer(_)) {
                        // Union debug prints the pointer bits (`%p`), not a
                        // followed pointer. A zero pattern is NULL.
                        CData::field_view(&data.address, &data.ty, field)
                            .and_then(|view| view.address.pointer_bits())
                            .filter(|bits| *bits != 0)
                            .map_or(Zval::Null, |bits| {
                                Zval::Str(ZStr::from_slice(format!("0x{bits:x}").as_bytes()))
                            })
                    } else {
                        CData::field_view(&data.address, &data.ty, field)
                            .map_or(Zval::Null, |value| value.read(vm))
                    };
                    (Key::from_bytes(field.name.as_bytes()), value, None)
                })
                .collect()
        }
        Kind::Function(_) => Vec::new(),
    })
}

fn type_from_string(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !static_allowed(vm, "type") {
        return Zval::Null;
    }
    parse_type(vm, &arg(args, 0)).map_or(Zval::Null, |ty| type_object(vm, ty))
}

fn type_of(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !api_allowed(vm) {
        return Zval::Null;
    }
    data(&arg(args, 0)).map_or(Zval::Null, |data| type_object(vm, data.ty))
}

fn size_of_value(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !api_allowed(vm) {
        return Zval::Null;
    }
    data_type(&arg(args, 0)).map_or(Zval::Null, |ty| Zval::Long(ty.size() as i64))
}

fn align_of_value(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !api_allowed(vm) {
        return Zval::Null;
    }
    data_type(&arg(args, 0)).map_or(Zval::Null, |ty| Zval::Long(ty.alignment() as i64))
}

fn array_type(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !api_allowed(vm) {
        return Zval::Null;
    }
    let Some(mut ty) = native_type(&arg(args, 0)) else {
        return Zval::Null;
    };
    let Zval::Arr(dimensions) = arg(args, 1) else {
        return Zval::Null;
    };
    match &*ty.0 {
        Kind::Function(_) => return error(vm, "Array of functions is not allowed"),
        Kind::Array(_, ArrayExtent::Incomplete) => {
            return error(vm, "Only the leftmost array can be undimensioned");
        }
        Kind::Scalar(Scalar::Void) => return error(vm, "Array of void type is not allowed"),
        Kind::Record(_) if ty.record().is_none() => {
            return error(vm, "Array of incomplete type is not allowed");
        }
        Kind::Enum(Enumeration { scalar: None, .. }) => {
            return error(vm, "Array of incomplete type is not allowed");
        }
        _ => {}
    }
    if dimensions.len() > 128 {
        return error(vm, "C type nesting is too deep");
    }
    let dimensions: Vec<_> = dimensions
        .iter()
        .map(|(_, v)| crate::vm::ops::to_long(&v))
        .collect();
    for length in dimensions.into_iter().rev() {
        let Ok(length) = usize::try_from(length) else {
            return error(vm, "negative array index");
        };
        if matches!(&*ty.0, Kind::Array(_, ArrayExtent::Incomplete)) {
            return error(vm, "only the leftmost array can be undimensioned");
        }
        let extent = if length == 0 {
            ArrayExtent::Incomplete
        } else {
            ArrayExtent::Fixed(length)
        };
        let Some(array) = ty.array(extent, false) else {
            return error(vm, "Array type is too large");
        };
        ty = array;
    }
    type_object(vm, ty)
}

fn address(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !api_allowed(vm) {
        return Zval::Null;
    }
    let argument = args.at(0).to_value();
    // The argument slot and this copy account for two reference handles.
    let variable = matches!(&argument, Zval::Ref(reference) if reference.refcount() > 2);
    let Some(data) = data(&argument.deref()) else {
        return Zval::Null;
    };
    if data.address.freed() {
        return error(vm, "Use after free()");
    }
    if data.pointer_type() && data.retained.is_some() && !variable {
        return error(
            vm,
            "FFI::addr() cannot create a reference to a temporary pointer",
        );
    }
    object(vm, CData::pointer(data.ty.pointer(), Some(data.address)))
}

fn is_null(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !api_allowed(vm) {
        return Zval::Null;
    }
    let Some(data) = data(&arg(args, 0)) else {
        return Zval::Null;
    };
    if data.address.freed() {
        return error(vm, "Use after free()");
    }
    if data.pointer_type() {
        Zval::Bool(data.pointer_target().is_none())
    } else {
        error(vm, "FFI\\Cdata is not a pointer")
    }
}

fn free(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !api_allowed(vm) {
        return Zval::Null;
    }
    let Some(data) = data(&arg(args, 0)) else {
        return Zval::Null;
    };
    if data.address.freed() {
        return error(vm, "Use after free()");
    }
    let target = if data.pointer_type() {
        let Some(target) = data.address.pointer() else {
            return Zval::Null;
        };
        target
    } else {
        data.address.clone()
    };
    if target.freed() {
        return error(vm, "Use after free()");
    }
    if !target.manually_managed() || target.offset != 0 {
        return error(vm, "free() non a C pointer");
    }
    vm.ext.ffi_mut().memory.free(&target);
    if data.pointer_type() {
        data.address.set_pointer(None);
    }
    Zval::Null
}

fn cast(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !static_allowed(vm, "cast") {
        return Zval::Null;
    }
    let Some(ty) = parse_type(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    let value = arg(args, 1);
    if let Kind::Pointer(_) = &*ty.0
        && let Some(bits) = match &value {
            Zval::Null => Some(0),
            Zval::Long(bits) => Some(*bits as usize),
            _ => None,
        }
    {
        let target = NonNull::new(bits as *mut u8).map(Address::external);
        return object(vm, CData::pointer(ty, target));
    }
    let Some(data) = data(&value) else {
        return error(vm, "Cannot cast this value to CData");
    };
    if data.address.freed() {
        return error(vm, "Use after free()");
    }
    match (&*ty.0, &*data.ty.0) {
        (Kind::Pointer(_), Kind::Pointer(_)) => {
            return object(vm, CData::pointer(ty, data.pointer_target()));
        }
        (Kind::Pointer(target), Kind::Array(element, _))
            if ty.child(target) == data.ty.child(element)
                || matches!(&*target.0, Kind::Scalar(Scalar::Void)) =>
        {
            return object(vm, CData::pointer(ty, Some(data.address)));
        }
        (Kind::Array(element, _), Kind::Pointer(target))
            if data.ty.child(target) == ty.child(element)
                || matches!(&*target.0, Kind::Scalar(Scalar::Void)) =>
        {
            return match data.memory() {
                Ok(address) => object(vm, CData::view(address, ty)),
                Err(message) => error(vm, message),
            };
        }
        _ => {}
    }
    if ty.size() > data.ty.size() {
        return error(vm, "attempt to cast to larger type");
    }
    object(vm, CData::view(data.address, ty))
}

fn length(vm: &mut Vm, size: &Zval, parameter: usize) -> Option<usize> {
    match usize::try_from(crate::vm::ops::to_long(size)) {
        Ok(length) => Some(length),
        Err(_) => {
            vm.arg_value_error(parameter, "must be greater than or equal to 0");
            None
        }
    }
}

fn string(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !api_allowed(vm) {
        return Zval::Null;
    }
    let Some(data) = data(&arg(args, 0)) else {
        return Zval::Null;
    };
    let explicit = arg(args, 1);
    let buffer = if has_arg(args, 1) && !explicit.is_null() {
        let Some(size) = length(vm, &explicit, 2) else {
            return Zval::Null;
        };
        data.snapshot(size).map(|block| block.bytes)
    } else {
        let kind = match &*data.ty.0 {
            Kind::Array(kind, _) | Kind::Pointer(kind) => kind,
            Kind::Scalar(_) | Kind::Enum(_) | Kind::Record(_) | Kind::Function(_) => {
                return error(vm, "FFI\\Cdata is not a C string");
            }
        };
        if !matches!(&*kind.0, Kind::Scalar(Scalar::Char)) {
            return error(vm, "FFI\\Cdata is not a C string");
        }
        let address = match data.memory() {
            Ok(address) => address,
            Err(message) => return error(vm, message),
        };
        if address.unbounded() {
            return address.c_string().map_or_else(
                || error(vm, "attempt to read over data boundary"),
                |bytes| Zval::Str(ZStr::from_slice(&bytes)),
            );
        }
        let size = if data.pointer_type() || data.ty.size() == 0 {
            address.remaining().unwrap_or(0)
        } else {
            data.ty.size()
        };
        address.read(size, |bytes| {
            bytes.split(|&b| b == 0).next().unwrap_or_default().to_vec()
        })
    };
    buffer.map_or_else(
        || error(vm, "attempt to read over data boundary"),
        |bytes| Zval::Str(ZStr::from_slice(&bytes)),
    )
}

fn read_buffer(vm: &mut Vm, value: &Zval, size: usize, parameter: usize) -> Option<Block> {
    let boundary_error = |boundary| {
        let attempt = if parameter == 1 { "attempt" } else { "Attempt" };
        format!("{attempt} to read over {boundary} boundary")
    };
    match value {
        Zval::Str(text) => match text.as_bytes().get(..size) {
            Some(bytes) => Some(Block::from_bytes(bytes.to_vec())),
            None => {
                error(vm, boundary_error("string"));
                None
            }
        },
        value => match data(value) {
            Some(data) => match data.snapshot(size) {
                Some(bytes) => Some(bytes),
                None => {
                    error(vm, boundary_error("data"));
                    None
                }
            },
            None => {
                vm.arg_type_error(
                    parameter,
                    &format!(
                        "must be of type FFI\\CData or string, {} given",
                        value.value_name()
                    ),
                );
                None
            }
        },
    }
}

fn check_read_bounds(vm: &mut Vm, value: &Zval, size: usize, parameter: usize) -> bool {
    let attempt = if parameter == 1 { "attempt" } else { "Attempt" };
    match value {
        Zval::Str(text) => {
            if size > text.len() {
                error(vm, format!("{attempt} to read over string boundary"));
                return false;
            }
            true
        }
        value => match data(value) {
            Some(data) => {
                if !data.check_size(size) {
                    error(vm, format!("{attempt} to read over data boundary"));
                    return false;
                }
                true
            }
            None => {
                vm.arg_type_error(
                    parameter,
                    &format!(
                        "must be of type FFI\\CData or string, {} given",
                        value.value_name()
                    ),
                );
                false
            }
        },
    }
}

fn memcpy(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !api_allowed(vm) {
        return Zval::Null;
    }
    let Some(data) = data(&arg(args, 0)) else {
        return Zval::Null;
    };
    let Some(size) = length(vm, &arg(args, 2), 3) else {
        return Zval::Null;
    };
    if !data.check_size(size) {
        return error(vm, "Attempt to write over data boundary");
    }
    let Some(source) = read_buffer(vm, &arg(args, 1), size, 2) else {
        return Zval::Null;
    };
    if !data
        .memory()
        .is_ok_and(|address| address.copy_from(&source))
    {
        return error(vm, "Attempt to write over data boundary");
    }
    Zval::Null
}

fn memcmp(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !api_allowed(vm) {
        return Zval::Null;
    }
    let Some(size) = length(vm, &arg(args, 2), 3) else {
        return Zval::Null;
    };
    let a0 = arg(args, 0);
    let a1 = arg(args, 1);
    if !check_read_bounds(vm, &a0, size, 1) || !check_read_bounds(vm, &a1, size, 2) {
        return Zval::Null;
    }
    let Some(left) = read_buffer(vm, &a0, size, 1) else {
        return Zval::Null;
    };
    let Some(right) = read_buffer(vm, &a1, size, 2) else {
        return Zval::Null;
    };
    Zval::Long(left.bytes.cmp(&right.bytes) as i64)
}

fn memset(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !api_allowed(vm) {
        return Zval::Null;
    }
    let Some(data) = data(&arg(args, 0)) else {
        return Zval::Null;
    };
    let Some(size) = length(vm, &arg(args, 2), 3) else {
        return Zval::Null;
    };
    let byte = crate::vm::ops::to_long(&arg(args, 1)) as u8;
    if !data.put(size, |slot| slot.fill(byte)) {
        return error(vm, "attempt to write over data boundary");
    }
    Zval::Null
}

fn this_type(vm: &Vm) -> Option<Type> {
    vm.this()
        .and_then(|obj| obj.native(|ty: &mut Type| ty.clone()))
}

fn get_name(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_type(vm).map_or(Zval::Null, |ty| Zval::from(ty.name().as_str()))
}

fn get_kind(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_type(vm).map_or(Zval::Null, |ty| Zval::Long(ty.id()))
}

fn get_size(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_type(vm).map_or(Zval::Null, |ty| Zval::Long(ty.size() as i64))
}

fn get_alignment(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_type(vm).map_or(Zval::Null, |ty| Zval::Long(ty.alignment() as i64))
}

fn get_attributes(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    this_type(vm).map_or(Zval::Null, |ty| {
        Zval::Long(
            i64::from(ty.readonly_element())
                | ty.layout_attributes()
                | match &*ty.0 {
                    Kind::Record(tag) => ty
                        .record()
                        .map_or_else(|| tag.attributes(), Record::attributes),
                    Kind::Enum(enumeration) => enumeration.attributes(),
                    Kind::Function(signature) if signature.variadic => 4,
                    _ => 0,
                },
        )
    })
}

fn get_enum_kind(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    match this_type(vm).as_ref().map(|ty| &*ty.0) {
        Some(Kind::Enum(enumeration)) => {
            Zval::Long(enumeration.scalar.unwrap_or(Scalar::U32) as i64)
        }
        _ => error(vm, "FFI\\CType is not an enumeration"),
    }
}

fn with_record(vm: &mut Vm, f: impl FnOnce(&mut Vm, &Type, &[Field]) -> Zval) -> Zval {
    match this_type(vm) {
        Some(ty) if matches!(&*ty.0, Kind::Record(_)) => {
            f(vm, &ty, ty.record().map_or(&[], |record| &record.fields))
        }
        _ => error(vm, "FFI\\CType is not a structure"),
    }
}

fn get_struct_field_names(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    with_record(vm, |_, _, fields| {
        Zval::arr(ZArray::from_list(
            fields
                .iter()
                .filter(|field| !field.name.is_empty())
                .map(|field| Zval::from(field.name.as_str()))
                .collect(),
        ))
    })
}

fn get_struct_field_offset(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    with_record(vm, |vm, _, fields| match Record::field(fields, &name) {
        Some(field) => Zval::Long(field.offset as i64),
        None => error(vm, "Wrong field name"),
    })
}

fn get_struct_field_type(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    with_record(vm, |vm, ty, fields| match Record::field(fields, &name) {
        Some(field) => type_object(vm, ty.child(&field.ty)),
        None => error(vm, "Wrong field name"),
    })
}

fn get_array_length(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    match this_type(vm).as_ref().map(|ty| &*ty.0) {
        Some(Kind::Array(_, extent)) => Zval::Long(extent.length() as i64),
        _ => error(vm, "FFI\\CType is not an array"),
    }
}

fn get_array_element_type(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    match this_type(vm).as_ref() {
        Some(ty) if let Kind::Array(element, _) = &*ty.0 => type_object(vm, ty.child(element)),
        _ => error(vm, "FFI\\CType is not an array"),
    }
}

fn get_pointer_type(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    match this_type(vm).as_ref() {
        Some(ty) if let Kind::Pointer(target) = &*ty.0 => type_object(vm, ty.child(target)),
        _ => error(vm, "FFI\\CType is not a pointer"),
    }
}

fn with_signature(vm: &mut Vm, f: impl FnOnce(&mut Vm, &Type, &types::Signature) -> Zval) -> Zval {
    match this_type(vm).as_ref() {
        Some(ty) if let Kind::Function(signature) = &*ty.0 => f(vm, ty, signature),
        _ => error(vm, "FFI\\CType is not a function"),
    }
}

fn get_func_abi(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    with_signature(vm, |_, _, _| Zval::Long(native::default_abi()))
}

fn get_func_result(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    with_signature(vm, |vm, ty, signature| {
        type_object(vm, ty.child(&signature.result))
    })
}

fn get_func_parameter_count(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    with_signature(vm, |_, _, signature| {
        Zval::Long(signature.parameters.len() as i64)
    })
}

fn get_func_parameter_type(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let index = crate::vm::ops::to_long(&arg(args, 0));
    with_signature(vm, |vm, function, signature| {
        match usize::try_from(index)
            .ok()
            .and_then(|index| signature.parameters.get(index))
        {
            Some(ty) => type_object(vm, function.child(ty)),
            None => error(vm, "Wrong parameter index"),
        }
    })
}

pub static FFI: BuiltinClass = BuiltinClass::new(
    "ffi",
    &[
        ("cdef", cdef),
        ("load", load),
        ("scope", scope),
        ("new", new_data),
        ("type", type_from_string),
        ("typeof", type_of),
        ("arraytype", array_type),
        ("sizeof", size_of_value),
        ("alignof", align_of_value),
        ("addr", address),
        ("free", free),
        ("isnull", is_null),
        ("cast", cast),
        ("string", string),
        ("memcpy", memcpy),
        ("memcmp", memcmp),
        ("memset", memset),
    ],
);

pub static CTYPE: BuiltinClass = BuiltinClass::new(
    "ffi\\ctype",
    &[
        ("getname", get_name),
        ("getkind", get_kind),
        ("getsize", get_size),
        ("getalignment", get_alignment),
        ("getattributes", get_attributes),
        ("getenumkind", get_enum_kind),
        ("getstructfieldnames", get_struct_field_names),
        ("getstructfieldoffset", get_struct_field_offset),
        ("getstructfieldtype", get_struct_field_type),
        ("getarraylength", get_array_length),
        ("getarrayelementtype", get_array_element_type),
        ("getpointertype", get_pointer_type),
        ("getfuncabi", get_func_abi),
        ("getfuncreturntype", get_func_result),
        ("getfuncparametercount", get_func_parameter_count),
        ("getfuncparametertype", get_func_parameter_type),
    ],
);

/// These APIs accept both static and scope-object calls.
pub fn wants_this(f: &crate::func::Func) -> bool {
    let crate::func::FuncBody::Builtin(function) = &f.body else {
        return false;
    };
    [new_data as crate::func::BuiltinFn, type_from_string, cast]
        .iter()
        .any(|entry| std::ptr::fn_addr_eq(*function, *entry))
}

//! main/streams/userspace.c: the stream wrapper class a script registers with
//! `stream_wrapper_register()`. Every op is a call back into userland, so the
//! wrapper object is moved out of `StreamData` while a method runs: the
//! callback can re-enter the VM (and the stream) without aliasing the borrow
//! the caller holds through `stream_of()`.

use std::cell::RefCell;
use std::rc::Rc;

use crate::object::ZObj;
use crate::resource::{Resource, ResourceKind, Stream, StreamData};
use crate::vm::Vm;
use crate::zval::{ZRef, ZStr, Zval};

pub struct UserStream {
    pub obj: Rc<RefCell<Option<ZObj>>>,
    /// the wrapper's class name, for the `Class::stream_read is not
    /// implemented!` warnings
    pub class: ZStr,
    /// `stream->eof` is set by the wrapper's own stream_eof()
    pub eof: bool,
    /// a missing stream_seek disables seeks for the life of the stream
    /// (userspace.c:763)
    pub no_seek: bool,
    /// the stream resource, for the PHP_STREAM_FLAG_NO_FCLOSE window
    pub res: std::rc::Weak<crate::resource::Resource>,
}

pub(crate) struct CastDescriptor {
    pub number: i32,
    // A descriptor cast borrows the returned stream without keeping it open.
    #[cfg(all(unix, feature = "ext-ev"))]
    pub source: std::rc::Weak<crate::resource::Resource>,
}

struct StreamCloseGuard {
    resource: Rc<Resource>,
    previous: bool,
}

impl StreamCloseGuard {
    fn new(resource: Rc<Resource>) -> Self {
        let previous = resource.no_fclose.replace(true);
        Self { resource, previous }
    }
}

impl Drop for StreamCloseGuard {
    fn drop(&mut self) {
        self.resource.no_fclose.set(self.previous);
    }
}

impl UserStream {
    pub fn new(obj: ZObj) -> UserStream {
        let class = obj.class_name().clone();
        UserStream {
            obj: Rc::new(RefCell::new(Some(obj))),
            class,
            eof: false,
            no_seek: false,
            res: std::rc::Weak::new(),
        }
    }
}

/// The result of one userland callback: the return value, or None when the
/// method does not exist (the C `zend_call_method_if_exists` FAILURE).
pub enum Called {
    Missing,
    Value(Zval),
    /// the callback threw; the C code returns -1 and the VM unwinds
    Threw,
}

impl UserStream {
    fn call(&mut self, vm: &mut Vm, method: &str, args: Vec<Zval>) -> Called {
        let obj = self.obj.borrow().clone();
        let Some(obj) = obj else {
            return Called::Missing;
        };
        let lc = method.to_ascii_lowercase();
        let call = match obj.ce().methods.get(lc.as_bytes()).cloned() {
            Some(f) => {
                let mut call = crate::vm::Call::new(f);
                call.this = Some(obj.clone());
                call.called_scope = Some(obj.ce().clone());
                call
            }
            None if obj.ce().magic.call.is_some() => {
                let fi = vm.caller_frame_idx();
                let Some(call) = vm.method_call_for(fi, &obj, method.as_bytes()) else {
                    return if vm.exception.is_some() {
                        Called::Threw
                    } else {
                        Called::Missing
                    };
                };
                call
            }
            None => return Called::Missing,
        };
        let r = vm.invoke_call(call, args);
        match (r, vm.exception.is_some()) {
            (Some(v), false) => Called::Value(v),
            (_, true) => Called::Threw,
            (None, false) => Called::Value(Zval::Undef),
        }
    }

    /// `zval_is_true` on a callback return value.
    fn truthy(v: &Zval) -> bool {
        match v {
            Zval::Bool(b) => *b,
            Zval::Null | Zval::Undef => false,
            Zval::Long(l) => *l != 0,
            Zval::Double(d) => *d != 0.0,
            Zval::Str(s) => !s.as_bytes().is_empty() && s.as_bytes() != b"0",
            _ => true,
        }
    }

    fn not_implemented(vm: &mut Vm, class: &ZStr, method: &str, assume_eof: bool) {
        let tail = if assume_eof { "! Assuming EOF" } else { "!" };
        let f = vm.current_function_name();
        vm.warn(format!(
            "{f}(): {}::{method} is not implemented{tail}",
            class.to_string_lossy()
        ));
    }

    /// `php_userstreamop_read` (userspace.c:573).
    pub fn read(&mut self, vm: &mut Vm, count: usize) -> Option<Vec<u8>> {
        let _guard = self.res.upgrade().map(StreamCloseGuard::new);
        let r = self.call(vm, "stream_read", vec![Zval::Long(count as i64)]);
        let class = self.class.clone();
        let result = match r {
            Called::Threw => return None,
            Called::Missing => {
                Self::not_implemented(vm, &class, "stream_read", true);
                self.eof = true;
                return None;
            }
            Called::Value(Zval::Bool(false)) => return None,
            Called::Value(value) => value,
        };
        let bytes = Self::coerce_read_value(vm, &result);
        // Zend releases the stream_read result as part of converting it,
        // before reporting an oversized result or asking about EOF.
        drop(result);
        vm.run_dtors_keep_exception();
        let mut bytes = bytes?;
        if bytes.len() > count {
            let f = vm.current_function_name();
            vm.warn(format!(
                "{f}(): {class}::stream_read - read {} bytes more data than requested ({} read, {count} max) - excess data will be lost",
                bytes.len() - count,
                bytes.len(),
                class = class.to_string_lossy()
            ));
            bytes.truncate(count);
        }
        match self.call(vm, "stream_eof", Vec::new()) {
            Called::Threw => return None,
            Called::Missing => {
                Self::not_implemented(vm, &class, "stream_eof", true);
                self.eof = true;
                return None;
            }
            Called::Value(v) => {
                if Self::truthy(&v) {
                    self.eof = true;
                }
            }
        }
        vm.run_dtors_keep_exception();
        Some(bytes)
    }

    /// `try_convert_to_string` (userspace.c:617): an object without
    /// __toString is a fatal "Object of class X could not be converted".
    fn coerce_read_value(vm: &mut Vm, v: &Zval) -> Option<Vec<u8>> {
        match v {
            Zval::Obj(o) => vm.object_to_string(o).map(|s| s.to_vec()),
            Zval::Ref(r) => Self::coerce_read_value(vm, &r.get()),
            Zval::Undef | Zval::Null | Zval::Bool(false) => Some(Vec::new()),
            other => Some(vm.zval_to_bytes_silent(other)),
        }
    }

    /// `php_userstreamop_write` (userspace.c:511).
    pub fn write(&mut self, vm: &mut Vm, data: &[u8]) -> Option<usize> {
        let r = {
            let _guard = self.res.upgrade().map(StreamCloseGuard::new);
            self.call(
                vm,
                "stream_write",
                vec![Zval::Str(ZStr::new(data.to_vec()))],
            )
        };
        let class = self.class.clone();
        match r {
            Called::Threw => None,
            Called::Missing => {
                Self::not_implemented(vm, &class, "stream_write", false);
                None
            }
            Called::Value(Zval::Bool(false)) => None,
            Called::Value(v) => {
                let n = crate::vm::ops::to_long(&v);
                if n > 0 && n as usize > data.len() {
                    let f = vm.current_function_name();
                    vm.warn(format!(
                        "{f}(): {class}::stream_write wrote {} bytes more data than requested ({} written, {} max)",
                        n as usize - data.len(),
                        n,
                        data.len(),
                        class = class.to_string_lossy()
                    ));
                    return Some(data.len());
                }
                Some(n.max(0) as usize)
            }
        }
    }

    /// `php_userstreamop_close` (userspace.c:694).
    pub fn close(&mut self, vm: &mut Vm) {
        let _ = self.call(vm, "stream_close", Vec::new());
        self.obj.replace(None);
    }

    /// `php_userstreamop_flush` (userspace.c:714).
    pub fn flush(&mut self, vm: &mut Vm) -> bool {
        let _guard = self.res.upgrade().map(StreamCloseGuard::new);
        matches!(self.call(vm, "stream_flush", Vec::new()), Called::Value(v) if Self::truthy(&v))
    }

    /// `php_userstreamop_seek` (userspace.c:731): stream_seek then stream_tell
    /// give the new offset.
    pub fn seek(&mut self, vm: &mut Vm, offset: i64, whence: i64) -> Option<i64> {
        let _guard = self.res.upgrade().map(StreamCloseGuard::new);
        let class = self.class.clone();
        let success = match self.call(
            vm,
            "stream_seek",
            vec![Zval::Long(offset), Zval::Long(whence)],
        ) {
            Called::Missing => {
                self.no_seek = true;
                return None;
            }
            Called::Threw => return None,
            Called::Value(value) => crate::vm::ops::truthy(&value),
        };
        vm.run_dtors_keep_exception();
        if !success {
            return None;
        }
        let position = match self.call(vm, "stream_tell", Vec::new()) {
            Called::Missing => {
                Self::not_implemented(vm, &class, "stream_tell", false);
                None
            }
            Called::Threw => None,
            Called::Value(Zval::Long(l)) => Some(l),
            Called::Value(_) => None,
        };
        vm.run_dtors_keep_exception();
        position
    }

    /// `php_userstreamop_cast` (userspace.c:1397): the fd of the stream the
    /// wrapper hands back, or None when it refuses.
    pub fn cast(&mut self, vm: &mut Vm, castas: i64) -> Option<i32> {
        self.cast_with_errors(vm, castas, true).map(|fd| fd.number)
    }

    pub(crate) fn cast_with_errors(
        &mut self,
        vm: &mut Vm,
        castas: i64,
        report_errors: bool,
    ) -> Option<CastDescriptor> {
        let class = self.class.clone();
        let mode = if castas == 3 { 3 } else { 0 };
        // userspace.c keeps the outer stream protected during validation and
        // during a recursive cast of the stream returned by the callback.
        let _guard = self.res.upgrade().map(StreamCloseGuard::new);
        let value = match self.call(vm, "stream_cast", vec![Zval::Long(mode)]) {
            Called::Threw => return None,
            Called::Missing => {
                if report_errors {
                    let f = vm.current_function_name();
                    vm.warn(format!(
                        "{f}(): {}::stream_cast is not implemented!",
                        class.to_string_lossy()
                    ));
                }
                return None;
            }
            Called::Value(value) => value,
        };
        if !crate::vm::ops::truthy(&value) {
            return None;
        }
        let invalid = if let Zval::Resource(resource) = value {
            if self.res.ptr_eq(&Rc::downgrade(&resource)) {
                if report_errors {
                    let f = vm.current_function_name();
                    vm.warn(format!(
                        "{f}(): {class}::stream_cast must not return itself",
                        class = class.to_string_lossy()
                    ));
                }
                return None;
            }
            let mut kind = resource.kind.try_borrow_mut().ok()?;
            if let ResourceKind::Stream(stream) = &mut *kind {
                return Self::cast_returned_stream(vm, &resource, stream, castas, report_errors);
            }
            "resource"
        } else {
            "argument"
        };

        // php_stream_from_zval_no_verify validates a truthy return even on a
        // probe. Only the warning controlled by retptr is skipped in that case.
        let function = vm.current_function_name();
        vm.type_error(format!(
            "{function}(): supplied {invalid} is not a valid stream resource"
        ));
        if report_errors {
            vm.docref_warning(
                &function,
                format!(
                    "{class}::stream_cast must return a stream resource",
                    class = class.to_string_lossy()
                )
                .as_bytes(),
            );
        }
        None
    }

    fn cast_returned_stream(
        vm: &mut Vm,
        _resource: &Rc<Resource>,
        stream: &mut Stream,
        castas: i64,
        request_descriptor: bool,
    ) -> Option<CastDescriptor> {
        // userspace.c calls the full php_stream_cast on the returned stream.
        // It reports failure even while the outer cast is only probing.
        if request_descriptor && castas != 3 {
            stream.synchronize_stdio_cast(vm);
        }
        if vm.exception.is_some() {
            return None;
        }
        if !stream.read_filters.is_empty() || !stream.write_filters.is_empty() {
            vm.docref_warning(
                &vm.current_function_name(),
                b"Cannot cast a filtered stream on this system",
            );
            return None;
        }
        let fd = match &mut stream.data {
            StreamData::User(wrapper) => wrapper.cast_with_errors(vm, castas, request_descriptor),
            _ => stream
                .descriptor_for_cast(vm, castas == 3, request_descriptor)
                .map(|number| CastDescriptor {
                    number,
                    #[cfg(all(unix, feature = "ext-ev"))]
                    source: Rc::downgrade(_resource),
                }),
        };
        if fd.is_none() {
            vm.docref_warning(
                &vm.current_function_name(),
                format!(
                    "Cannot represent a stream of type {} as a {}",
                    stream.stream_type,
                    Self::cast_name(castas)
                )
                .as_bytes(),
            );
        } else if stream.unread_bytes() > 0 {
            #[cfg(all(unix, feature = "ext-ev"))]
            if matches!(
                stream.data,
                StreamData::EvFd {
                    stdio: super::ev::fd::StdioCast::Stream,
                    ..
                }
            ) {
                return fd;
            }
            // Unlike the outer EvIo cast, this recursive cast has no INTERNAL flag.
            vm.docref_warning(
                &vm.current_function_name(),
                format!(
                    "{} bytes of buffered data lost during stream conversion!",
                    stream.unread_bytes()
                )
                .as_bytes(),
            );
        }
        fd
    }

    pub(crate) fn cast_name(castas: i64) -> &'static str {
        match castas {
            0 => "STDIO FILE*",
            1 => "File Descriptor",
            2 => "Socket Descriptor",
            _ => "select()able descriptor",
        }
    }

    /// `php_userstreamop_stat` (userspace.c:855): the wrapper's array fills a
    /// statbuf. Only the fields fstat/stat report come back.
    pub fn stat(&mut self, vm: &mut Vm) -> Option<Vec<(String, i64)>> {
        let class = self.class.clone();
        match self.call(vm, "stream_stat", Vec::new()) {
            Called::Threw => None,
            Called::Missing => {
                Self::not_implemented(vm, &class, "stream_stat", false);
                None
            }
            Called::Value(Zval::Arr(a)) => {
                let mut out = Vec::new();
                for name in [
                    "dev", "ino", "mode", "nlink", "uid", "gid", "rdev", "size", "atime", "mtime",
                    "ctime", "blksize", "blocks",
                ] {
                    let v = a.query_str(name.as_bytes(), Zval::clone);
                    if let Some(v) = v {
                        let v = v.deref();
                        out.push((name.to_string(), crate::vm::ops::to_long(&v)));
                    }
                }
                Some(out)
            }
            Called::Value(_) => None,
        }
    }

    /// `user_wrapper_stat_url` (userspace.c:1100).
    pub fn url_stat(&mut self, vm: &mut Vm, url: &[u8], flags: i64) -> Option<Vec<(String, i64)>> {
        let class = self.class.clone();
        let args = vec![Zval::Str(ZStr::new(url.to_vec())), Zval::Long(flags)];
        match self.call(vm, "url_stat", args) {
            Called::Threw => None,
            Called::Missing => {
                Self::not_implemented(vm, &class, "url_stat", false);
                None
            }
            Called::Value(Zval::Arr(a)) => {
                let mut out = Vec::new();
                for name in [
                    "dev", "ino", "mode", "nlink", "uid", "gid", "rdev", "size", "atime", "mtime",
                    "ctime", "blksize", "blocks",
                ] {
                    let v = a.query_str(name.as_bytes(), Zval::clone);
                    if let Some(v) = v {
                        let v = v.deref();
                        out.push((name.to_string(), crate::vm::ops::to_long(&v)));
                    }
                }
                Some(out)
            }
            Called::Value(_) => None,
        }
    }

    /// One of the wrapper's metadata ops (userspace.c:1066-1266): only a bool
    /// return counts, and a missing method warns.
    pub fn meta(&mut self, vm: &mut Vm, method: &str, args: Vec<Zval>) -> bool {
        let class = self.class.clone();
        match self.call(vm, method, args) {
            Called::Missing => {
                let f = vm.current_function_name();
                vm.warn(format!(
                    "{f}(): {}::{method} is not implemented!",
                    class.to_string_lossy()
                ));
                false
            }
            Called::Value(Zval::Bool(b)) => b,
            _ => false,
        }
    }

    /// `user_stream_set_check_liveliness` (userspace.c:855):
    /// `PHP_STREAM_OPTION_CHECK_LIVENESS` from `_php_stream_eof`.
    pub fn check_eof(&mut self, vm: &mut Vm) -> bool {
        let class = self.class.clone();
        match self.call(vm, "stream_eof", Vec::new()) {
            Called::Threw => true,
            Called::Missing => {
                Self::not_implemented(vm, &class, "stream_eof", true);
                true
            }
            Called::Value(Zval::Bool(b)) => b,
            Called::Value(v) => {
                let f = vm.current_function_name();
                vm.warn(format!(
                    "{f}(): {class}::stream_eof value must be of type bool, {} given",
                    v.type_name(),
                    class = class.to_string_lossy()
                ));
                true
            }
        }
    }

    /// `zend_is_callable` on a wrapper method (userspace.c:946).
    pub fn has_method(&self, method: &str) -> bool {
        match self.obj.borrow().clone() {
            Some(o) => o.ce().methods.contains_key(method.as_bytes()),
            None => false,
        }
    }

    /// `user_stream_set_locking` (userspace.c:872): 0 = ok, -1 = error,
    /// -2 = not implemented. `value == 0` is the support test, which never
    /// warns.
    pub fn set_locking(&mut self, vm: &mut Vm, value: i64) -> i32 {
        let class = self.class.clone();
        // the PHP_LOCK_* values match LOCK_SH/EX/UN/NB on this platform
        let mut lock = if value & 4 != 0 { 4 } else { 0 };
        match value & !4 {
            1 => lock |= 1,
            2 => lock |= 2,
            3 => lock |= 3,
            _ => {}
        }
        match self.call(vm, "stream_lock", vec![Zval::Long(lock)]) {
            Called::Missing => {
                if value == 0 {
                    return 0;
                }
                let f = vm.current_function_name();
                vm.warn(format!(
                    "{f}(): {}::stream_lock is not implemented!",
                    class.to_string_lossy()
                ));
                -1
            }
            Called::Threw => -1,
            Called::Value(Zval::Bool(b)) => {
                if b {
                    0
                } else {
                    1
                }
            }
            Called::Value(Zval::Undef) => -1,
            // a non-bool return is NOTIMPL: the caller decides what to do
            Called::Value(_) => -2,
        }
    }

    /// `user_stream_set_truncation` (userspace.c:943): a `stream_truncate`
    /// with the new size; only a bool return counts.
    pub fn set_truncation(&mut self, vm: &mut Vm, size: i64) -> bool {
        let class = self.class.clone();
        match self.call(vm, "stream_truncate", vec![Zval::Long(size)]) {
            Called::Missing | Called::Threw => false,
            Called::Value(Zval::Bool(b)) => b,
            Called::Value(v) => {
                let f = vm.current_function_name();
                vm.warn(format!(
                    "{f}(): {class}::stream_truncate value must be of type bool, {} given",
                    v.type_name(),
                    class = class.to_string_lossy()
                ));
                false
            }
        }
    }

    /// `user_stream_set_option` (userspace.c:996). `arg2` is the ptrparam:
    /// None is a null third argument.
    pub fn set_option(&mut self, vm: &mut Vm, option: i64, arg1: i64, arg2: Option<i64>) -> bool {
        let class = self.class.clone();
        let arg2 = match arg2 {
            Some(v) => Zval::Long(v),
            None => Zval::Null,
        };
        let args = vec![Zval::Long(option), Zval::Long(arg1), arg2];
        match self.call(vm, "stream_set_option", args) {
            Called::Missing => {
                let f = vm.current_function_name();
                vm.warn(format!(
                    "{f}(): {}::stream_set_option is not implemented!",
                    class.to_string_lossy()
                ));
                false
            }
            Called::Value(v) => Self::truthy(&v),
            _ => false,
        }
    }

    /// `php_userstreamop_readdir` (userspace.c:1323): false ends the listing,
    /// anything else is the entry name.
    pub fn readdir(&mut self, vm: &mut Vm) -> Option<Vec<u8>> {
        let class = self.class.clone();
        match self.call(vm, "dir_readdir", Vec::new()) {
            Called::Threw => None,
            Called::Missing => {
                let f = vm.current_function_name();
                vm.warn(format!(
                    "{f}(): {}::dir_readdir is not implemented!",
                    class.to_string_lossy()
                ));
                None
            }
            Called::Value(Zval::Bool(false)) | Called::Value(Zval::Bool(true)) => None,
            Called::Value(v) => Some(match v {
                Zval::Obj(o) => vm.object_to_string(&o).map(|s| s.to_vec())?,
                other => vm.zval_to_bytes_silent(&other),
            }),
        }
    }

    /// `php_userstreamop_rewinddir` (userspace.c:1383).
    pub fn rewinddir(&mut self, vm: &mut Vm) {
        let _ = self.call(vm, "dir_rewinddir", Vec::new());
    }

    /// `php_userstreamop_closedir` (userspace.c:1364).
    pub fn closedir(&mut self, vm: &mut Vm) {
        let _ = self.call(vm, "dir_closedir", Vec::new());
        self.obj.replace(None);
    }
}

/// True for a callback result that means success (userspace.c's zval_is_true).
pub fn is_true(v: &Zval) -> bool {
    UserStream::truthy(v)
}

/// The wrapper object's `$this->context` slot: `user_stream_create_object`
/// (userspace.c:222) writes the context resource into it, and a typed
/// property that rejects a resource throws from there.
pub fn set_context(vm: &mut Vm, obj: &ZObj, ctx: &Option<Zval>) -> bool {
    // `add_property_resource(object, "context", ...)`: the property is added
    // even when the class never declared it, so `$this->context` works in
    // wrappers that only read it
    let name = ZStr::from("context");
    let v = match ctx {
        Some(c) => c.clone(),
        None => Zval::Null,
    };
    vm.write_property_scoped(obj, &name, v, None, false)
        .is_some()
        && vm.exception.is_none()
}

/// Instantiate the wrapper class the way `user_stream_create_object` does:
/// interfaces, traits and abstract classes never produce a stream.
pub fn new_wrapper(vm: &mut Vm, class: &ZStr, ctx: &Option<Zval>) -> Option<UserStream> {
    let ce = vm.find_class(class.as_bytes())?;
    // user_stream_create_object (userspace.c:255): an interface, trait or
    // abstract class leaves the object undefined without raising an error,
    // and the caller then warns "operation failed"
    if ce.flags
        & (crate::class::cflags::INTERFACE
            | crate::class::cflags::TRAIT
            | crate::class::cflags::IMPLICIT_ABSTRACT
            | crate::class::cflags::ABSTRACT)
        != 0
    {
        return None;
    }
    let o = vm.instantiate(&ce)?;
    // `user_stream_create_object` adds the `context` property *before* calling
    // the constructor, and skips the constructor when that threw
    if !set_context(vm, &o, ctx) {
        return None;
    }
    if let Some(f) = ce.magic.ctor.clone() {
        let _ = vm.call_method_func(o.clone(), f, Vec::new());
        if vm.exception.is_some() {
            return None;
        }
    }
    Some(UserStream::new(o))
}

/// The `stream_open` call (userspace.c:322): a `&$opened_path` out-parameter
/// the wrapper may fill.
pub fn stream_open(
    us: &mut UserStream,
    vm: &mut Vm,
    path: &[u8],
    mode: &[u8],
    options: i64,
) -> Result<(), &'static str> {
    let opened = ZRef::new(Zval::Null);
    let args = vec![
        Zval::Str(ZStr::new(path.to_vec())),
        Zval::Str(ZStr::new(mode.to_vec())),
        Zval::Long(options),
        Zval::Ref(opened.clone()),
    ];
    match us.call(vm, "stream_open", args) {
        Called::Threw => Err(""),
        Called::Missing => Err("is not implemented"),
        Called::Value(v) if UserStream::truthy(&v) => Ok(()),
        Called::Value(_) => Err("call failed"),
    }
}

/// A `dir_opendir` call (userspace.c:398).
pub fn dir_opendir(
    us: &mut UserStream,
    vm: &mut Vm,
    path: &[u8],
    options: i64,
) -> Result<(), &'static str> {
    let args = vec![Zval::Str(ZStr::new(path.to_vec())), Zval::Long(options)];
    match us.call(vm, "dir_opendir", args) {
        Called::Threw => Err(""),
        Called::Missing => Err("is not implemented"),
        Called::Value(v) if UserStream::truthy(&v) => Ok(()),
        Called::Value(_) => Err("call failed"),
    }
}

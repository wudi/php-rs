use std::fs::File;
use std::io::{self, SeekFrom, Write};
use std::os::fd::{FromRawFd, RawFd};
use std::ptr::NonNull;
use std::rc::{Rc, Weak};

use crate::builtins::sockext::{self, EvStreamLink};
use crate::builtins::userstream::{CastDescriptor, UserStream};
use crate::net::NetSocket;
use crate::resource::{Resource, ResourceKind, Stream, StreamData};
use crate::vm::Vm;
use crate::zval::Zval;

#[derive(Clone)]
enum SocketSource {
    Stream(Weak<Resource>),
    Object(EvStreamLink),
}

/// EvIo::$fd exposes a plain stream without taking ownership of the watched
/// descriptor. Operations that need a Rust File borrow it through a short-lived
/// duplicate. Creating or closing the PHP stream never closes the watched fd.
#[derive(Clone)]
pub struct WatcherFd {
    raw: RawFd,
    socket_source: Option<SocketSource>,
}

#[derive(Default)]
pub enum StdioCast {
    #[default]
    Uncast,
    File(BorrowedStdio),
    // A filtered or write-only stream uses PHP's stream-backed FILE instead
    // of changing the underlying stdio ops. The choice survives later casts.
    Stream,
}

impl StdioCast {
    /// Reports the first stream-backed cast that needs libc's initial seek.
    pub(crate) fn prepare(&mut self, fd: &WatcherFd, filtered: bool) -> bool {
        if !matches!(self, Self::Uncast) {
            return false;
        }
        let access = fd.access_mode();
        *self = match access {
            Some(mode) if !filtered && mode != libc::O_WRONLY => {
                BorrowedStdio::new(fd).map_or(Self::Stream, Self::File)
            }
            _ => Self::Stream,
        };
        cfg!(target_os = "linux") && matches!(self, Self::Stream) && access.is_some()
    }

    pub(crate) fn file_mut(&mut self) -> Option<&mut BorrowedStdio> {
        match self {
            Self::File(file) => Some(file),
            _ => None,
        }
    }
}

/// A read-only libc FILE which borrows the watched descriptor and keeps it open
/// only as long as its original owner does.
pub struct BorrowedStdio {
    handle: NonNull<libc::FILE>,
    _fd: Rc<WatcherFd>,
    last_op: Option<StdioOp>,
}

#[derive(Clone, Copy, PartialEq)]
enum StdioOp {
    Read,
    Write,
}

unsafe extern "C" {
    fn phprs_ev_stdio_open(fd: RawFd, cookie: *mut libc::c_void) -> *mut libc::FILE;
    fn phprs_ev_stdio_close(file: *mut libc::FILE);
    fn phprs_ev_fd_sync(fd: RawFd, data_only: libc::c_int) -> libc::c_int;
}

#[unsafe(no_mangle)]
unsafe extern "C" fn phprs_ev_stdio_read(
    cookie: *mut libc::c_void,
    buffer: *mut libc::c_char,
    size: libc::size_t,
) -> libc::ssize_t {
    // SAFETY: BorrowedStdio keeps this WatcherFd alive until fclose returns.
    let fd = unsafe { &*cookie.cast::<WatcherFd>() };
    if fd.watch_readiness(false).is_err() {
        return -1;
    }
    // SAFETY: libc passed a buffer of this size for the lifetime of the call.
    unsafe { libc::read(fd.raw, buffer.cast(), size) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn phprs_ev_stdio_seek(
    cookie: *mut libc::c_void,
    offset: libc::off_t,
    whence: libc::c_int,
) -> libc::off_t {
    // SAFETY: the cookie has the same lifetime as in phprs_ev_stdio_read.
    let fd = unsafe { &*cookie.cast::<WatcherFd>() };
    unsafe { libc::lseek(fd.raw, offset, whence) }
}

impl BorrowedStdio {
    fn new(fd: &WatcherFd) -> Option<Self> {
        let fd = Rc::new(fd.clone());
        // SAFETY: the shared handle outlives the FILE. The callbacks only read it.
        let handle = NonNull::new(unsafe {
            phprs_ev_stdio_open(fd.raw, Rc::as_ptr(&fd).cast_mut().cast())
        })?;
        Some(Self {
            handle,
            _fd: fd,
            last_op: None,
        })
    }

    pub(crate) fn read(&mut self, buf: &mut [u8], seekable: bool) -> (usize, bool) {
        self.switch_to(StdioOp::Read, seekable);
        let file = self.handle.as_ptr();
        // SAFETY: the buffer and FILE are valid and owned by these borrows.
        unsafe {
            let count = libc::fread(buf.as_mut_ptr().cast(), 1, buf.len(), file);
            (count, libc::feof(file) != 0)
        }
    }

    pub(crate) fn write(&mut self, seekable: bool) {
        self.switch_to(StdioOp::Write, seekable);
    }

    fn switch_to(&mut self, op: StdioOp, seekable: bool) {
        if seekable && self.last_op.is_some_and(|previous| previous != op) {
            let _ = self.seek(SeekFrom::Current(0));
        }
        self.last_op = Some(op);
    }

    pub(crate) fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let (offset, whence) = match pos {
            SeekFrom::Start(offset) => (offset as libc::off_t, libc::SEEK_SET),
            SeekFrom::Current(offset) => (offset as libc::off_t, libc::SEEK_CUR),
            SeekFrom::End(offset) => (offset as libc::off_t, libc::SEEK_END),
        };
        // SAFETY: the FILE is still open and these operations use its callbacks.
        if unsafe { libc::fseeko(self.handle.as_ptr(), offset, whence) } != 0 {
            return Err(io::Error::last_os_error());
        }
        self.position()
    }

    pub(crate) fn position(&self) -> io::Result<u64> {
        let position = unsafe { libc::ftello(self.handle.as_ptr()) };
        u64::try_from(position).map_err(|_| io::Error::last_os_error())
    }

    pub(crate) fn flush(&mut self) -> bool {
        unsafe { libc::fflush(self.handle.as_ptr()) == 0 }
    }

    pub(crate) fn set_buffer(&mut self, size: usize) -> bool {
        let mode = if size == 0 {
            libc::_IONBF
        } else {
            libc::_IOFBF
        };
        unsafe { libc::setvbuf(self.handle.as_ptr(), std::ptr::null_mut(), mode, size) == 0 }
    }
}

impl Drop for BorrowedStdio {
    fn drop(&mut self) {
        // SAFETY: the shim detaches the borrowed descriptor before fclose.
        unsafe { phprs_ev_stdio_close(self.handle.as_ptr()) };
    }
}

pub(crate) fn sync(raw: RawFd, data_only: bool) -> bool {
    // SAFETY: the syscall checks the descriptor; the caller owns no handle here.
    unsafe { phprs_ev_fd_sync(raw, i32::from(data_only)) == 0 }
}

#[cfg(target_os = "linux")]
struct StreamCast<'a, 'stack> {
    resource: &'a Resource,
    vm: &'a mut Vm<'stack>,
    write_only: bool,
    panic: Option<Box<dyn std::any::Any + Send>>,
}

#[cfg(target_os = "linux")]
unsafe extern "C" {
    fn phprs_ev_stdio_init_stream_cast(
        cookie: *mut libc::c_void,
        position: libc::off_t,
        read: unsafe extern "C" fn(*mut libc::c_void, *mut libc::c_char, usize) -> libc::ssize_t,
        seek: unsafe extern "C" fn(
            *mut libc::c_void,
            *mut libc::off64_t,
            libc::c_int,
        ) -> libc::c_int,
    );
}

#[cfg(target_os = "linux")]
pub(crate) fn initialize_stream_cast(vm: &mut Vm, resource: &Resource) {
    let (position, write_only) = {
        let Some(stream) = crate::resource::stream_of_resource(vm, resource) else {
            return;
        };
        let StreamData::EvFd { fd, .. } = &stream.data else {
            return;
        };
        if stream.position <= 0 {
            return;
        }
        (stream.position, fd.access_mode() == Some(libc::O_WRONLY))
    };
    let mut context = StreamCast {
        resource,
        vm,
        write_only,
        panic: None,
    };
    // SAFETY: C invokes these callbacks synchronously, while context is live.
    unsafe {
        phprs_ev_stdio_init_stream_cast(
            (&mut context as *mut StreamCast<'_, '_>).cast(),
            position as libc::off_t,
            stream_cast_read,
            stream_cast_seek,
        );
    }
    if let Some(panic) = context.panic {
        std::panic::resume_unwind(panic);
    }
}

#[cfg(target_os = "linux")]
impl StreamCast<'_, '_> {
    fn callback<T: Copy>(&mut self, error: T, op: impl FnOnce(&mut Self) -> T) -> T {
        if self.panic.is_some() {
            return error;
        }
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| op(self))) {
            Ok(value) => value,
            Err(panic) => {
                self.panic = Some(panic);
                error
            }
        }
    }
}

#[cfg(target_os = "linux")]
unsafe extern "C" fn stream_cast_read(
    cookie: *mut libc::c_void,
    buffer: *mut libc::c_char,
    size: usize,
) -> libc::ssize_t {
    if size == 0 {
        return 0;
    }
    // SAFETY: supplied by initialize_stream_cast for this call, along with a
    // writable buffer of size bytes.
    let context = unsafe { &mut *cookie.cast::<StreamCast<'_, '_>>() };
    context.callback(-1, |context| {
        let Some(mut stream) = crate::resource::stream_of_resource(context.vm, context.resource)
        else {
            errno::set_errno(errno::Errno(libc::EBADF));
            return -1;
        };
        if context.write_only {
            let amount = stream.write_only_cast_read_size(size);
            drop(stream);
            let name = context.vm.current_function_name();
            let code = libc::EBADF;
            let message = super::super::streams::os_error_text(code);
            context.vm.notice(format!(
                "{name}(): Read of {amount} bytes failed with errno={code} {message}"
            ));
            errno::set_errno(errno::Errno(code));
            return -1;
        }
        let Some(bytes) = stream.read_some(size, context.vm) else {
            return -1;
        };
        let count = bytes.len().min(size);
        // SAFETY: the bytes have their own allocation and the copy fits the
        // destination buffer supplied by libc.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer.cast(), count) };
        count as libc::ssize_t
    })
}

#[cfg(target_os = "linux")]
unsafe extern "C" fn stream_cast_seek(
    cookie: *mut libc::c_void,
    offset: *mut libc::off64_t,
    whence: libc::c_int,
) -> libc::c_int {
    // SAFETY: the cookie belongs to initialize_stream_cast and glibc
    // supplies an initialized offset in writable storage.
    let context = unsafe { &mut *cookie.cast::<StreamCast<'_, '_>>() };
    context.callback(-1, |context| {
        let position = unsafe { *offset };
        let Some(mut stream) = crate::resource::stream_of_resource(context.vm, context.resource)
        else {
            return -1;
        };
        let result = stream.seek_with_status(position, i64::from(whence), context.vm);
        drop(stream);
        if result.is_none() {
            let name = context.vm.current_function_name();
            context
                .vm
                .warn(format!("{name}(): Stream does not support seeking"));
        }
        // Zend reports the seek status through the offset pointer in this cookie.
        let status = if result == Some(true) { 0 } else { -1 };
        unsafe { *offset = i64::from(status) };
        status
    })
}

impl WatcherFd {
    pub(crate) const STREAM_TYPE: &'static str = "STDIO";
    pub(crate) const STREAM_MODE: &'static [u8] = b"r";

    fn access_mode(&self) -> Option<libc::c_int> {
        let flags = unsafe { libc::fcntl(self.raw, libc::F_GETFL) };
        (flags >= 0).then_some(flags & libc::O_ACCMODE)
    }

    pub(super) fn parse(vm: &mut Vm, value: Zval) -> Option<Self> {
        let error = match value {
            Zval::Long(fd) if (fd as i32) >= 0 => return Some(Self::raw(fd as i32)),
            Zval::Resource(resource) => {
                if let Some(mut stream) = crate::resource::stream_of_resource(vm, &resource) {
                    if matches!(stream.stream_type, "MEMORY" | "TEMP") {
                        "Cannot fetch file descriptor from memory based stream"
                    } else {
                        // A filtered stream cannot be cast to a readiness or
                        // file descriptor by PHP's stream layer.
                        if !stream.read_filters.is_empty() || !stream.write_filters.is_empty() {
                            return None;
                        }
                        if matches!(stream.data, StreamData::User(_)) {
                            return Self::cast_user_stream(vm, &mut stream);
                        }
                        let raw = if matches!(stream.data, StreamData::Net(_)) {
                            stream.descriptor_for_cast(vm, true, true)
                        } else {
                            stream.as_raw_fd()
                        }
                        .filter(|fd| *fd >= 0)?;
                        return Some(match &stream.data {
                            StreamData::Net(_) => Self {
                                raw,
                                socket_source: Some(SocketSource::Stream(Rc::downgrade(&resource))),
                            },
                            StreamData::EvFd { fd, .. } => fd.clone(),
                            _ => Self::raw(raw),
                        });
                    }
                } else {
                    "valid PHP stream resource expected"
                }
            }
            Zval::Obj(object) if object.ce().lcname.as_bytes() == b"socket" => {
                return sockext::ev_fd(&object).map(|(raw, stream)| Self {
                    raw,
                    socket_source: Some(SocketSource::Object(stream)),
                });
            }
            _ => "Invalid file descriptor",
        };
        vm.throw_error("Exception", error);
        None
    }

    fn cast_user_stream(vm: &mut Vm, stream: &mut Stream) -> Option<Self> {
        const FOR_SELECT: i64 = 3;
        const FILE_DESCRIPTOR: i64 = 1;
        for castas in [FOR_SELECT, FILE_DESCRIPTOR] {
            // PECL checks php_stream_can_cast before it requests the descriptor.
            let StreamData::User(wrapper) = &mut stream.data else {
                return None;
            };
            let can_cast = wrapper.cast_with_errors(vm, castas, false).is_some();
            if vm.exception.is_some() {
                return None;
            }
            if !can_cast {
                continue;
            }
            if castas == FILE_DESCRIPTOR {
                // A real descriptor cast synchronizes the buffer. A select
                // cast leaves it alone because it only borrows readiness.
                stream.synchronize_stdio_cast(vm);
            }
            if vm.exception.is_some() {
                return None;
            }
            let StreamData::User(wrapper) = &mut stream.data else {
                return None;
            };
            let fd = wrapper.cast_with_errors(vm, castas, true);
            if fd.is_none() {
                vm.docref_warning(
                    &vm.current_function_name(),
                    format!(
                        "Cannot represent a stream of type user-space as a {}",
                        UserStream::cast_name(castas)
                    )
                    .as_bytes(),
                );
            }
            return fd.and_then(Self::from_cast);
        }
        None
    }

    fn from_cast(descriptor: CastDescriptor) -> Option<Self> {
        let raw = descriptor.number;
        if raw < 0 {
            return None;
        }
        if let Some(resource) = descriptor.source.upgrade()
            && let Ok(kind) = resource.kind.try_borrow()
            && let ResourceKind::Stream(stream) = &*kind
        {
            match &stream.data {
                StreamData::Net(_) => {
                    return Some(Self {
                        raw,
                        socket_source: Some(SocketSource::Stream(descriptor.source)),
                    });
                }
                StreamData::EvFd { fd, .. } => return Some(fd.clone()),
                _ => {}
            }
        }
        Some(Self::raw(raw))
    }

    fn raw(raw: RawFd) -> Self {
        Self {
            raw,
            socket_source: None,
        }
    }

    pub(crate) fn number(&self) -> RawFd {
        self.raw
    }

    pub(crate) fn file(&self) -> io::Result<File> {
        // SAFETY: F_DUPFD_CLOEXEC either returns an owned descriptor or fails.
        let duplicate = unsafe { libc::fcntl(self.raw, libc::F_DUPFD_CLOEXEC, 0) };
        if duplicate < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { File::from_raw_fd(duplicate) })
    }

    pub(crate) fn truncate(&self, size: u64) -> bool {
        self.file().and_then(|file| file.set_len(size)).is_ok()
    }

    pub(crate) fn write(&self, vm: &mut Vm, data: &[u8]) -> Option<usize> {
        let mut written = 0;
        let mut write = || -> io::Result<()> {
            let mut file = self.file()?;
            while written < data.len() {
                self.watch_readiness(true)?;
                let count = file.write(&data[written..])?;
                vm.ext.stat_cache.clear();
                if count == 0 {
                    break;
                }
                written += count;
            }
            Ok(())
        };

        // The PHP stdio write op returns zero for EAGAIN. The enclosing
        // stream reports any bytes that were accepted by earlier writes.
        match write() {
            Ok(()) => Some(written),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Some(written),
            Err(error) => {
                let code = error.raw_os_error().unwrap_or(0);
                if code != libc::EINTR {
                    let function = vm.current_function_name();
                    let remaining = data.len() - written;
                    let message = super::super::streams::os_error_text(code);
                    vm.notice(format!(
                        "{function}(): Write of {remaining} bytes failed with errno={code} {message}"
                    ));
                    vm.ext.stat_cache.clear();
                }
                (written != 0).then_some(written)
            }
        }
    }

    fn socket<R>(&self, operation: impl FnOnce(&mut NetSocket) -> R) -> Option<R> {
        let resource = match self.socket_source.as_ref()? {
            SocketSource::Stream(stream) => stream.upgrade(),
            SocketSource::Object(link) => link.borrow().upgrade(),
        }?;
        let mut kind = resource.kind.try_borrow_mut().ok()?;
        match &mut *kind {
            ResourceKind::Stream(stream) => match &mut stream.data {
                StreamData::Net(socket) if socket.raw_fd() == self.raw => Some(operation(socket)),
                _ => None,
            },
            _ => None,
        }
    }

    pub(crate) fn watch_readiness(&self, write: bool) -> io::Result<()> {
        // The VM uses nonblocking OS sockets underneath its blocking streams.
        if self.socket(|socket| socket.ev_fd_blocked.unwrap_or(socket.blocked)) == Some(true) {
            crate::net::poll_ready(self.raw, write, None)?;
        }
        Ok(())
    }

    pub(crate) fn blocked(&self) -> bool {
        self.socket(|socket| socket.ev_fd_blocked.unwrap_or(socket.blocked))
            .unwrap_or_else(|| {
                let flags = unsafe { libc::fcntl(self.raw, libc::F_GETFL) };
                flags & libc::O_NONBLOCK == 0
            })
    }

    pub(crate) fn set_blocking(&self, block: bool) -> bool {
        if self
            .socket(|socket| socket.ev_fd_blocked = Some(block))
            .is_some()
        {
            return true;
        }
        let flags = unsafe { libc::fcntl(self.raw, libc::F_GETFL) };
        if flags < 0 {
            return false;
        }
        let flags = if block {
            flags & !libc::O_NONBLOCK
        } else {
            flags | libc::O_NONBLOCK
        };
        unsafe { libc::fcntl(self.raw, libc::F_SETFL, flags) == 0 }
    }

    pub(super) fn stream_position(&self) -> (i64, bool) {
        if !super::super::streams::fd_is_seekable(self.raw) {
            return (-1, false);
        }
        // SAFETY: lseek only receives scalar parameters and leaves the
        // descriptor offset unchanged for SEEK_CUR with a zero offset.
        let position = unsafe { libc::lseek(self.raw, 0, libc::SEEK_CUR) } as i64;
        let seekable =
            position >= 0 || io::Error::last_os_error().raw_os_error() != Some(libc::ESPIPE);
        (position, seekable)
    }
}

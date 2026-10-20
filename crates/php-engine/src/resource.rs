//! PHP resources (`zend_resource`): streams and processes.

use std::cell::RefCell;
use std::io::{Read, Seek, SeekFrom, Write};
use std::rc::Rc;

use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

pub enum StreamData {
    File(std::fs::File),
    Stdin,
    Stdout,
    Stderr,
    /// pipe end taken out of a `std::process::Child` at proc_open time
    PipeRead(Box<dyn Read + Send>),
    PipeWrite(Box<dyn Write + Send>),
}

impl StreamData {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        match self {
            StreamData::File(f) => f.seek(pos),
            _ => Err(std::io::Error::from_raw_os_error(libc::ESPIPE)),
        }
    }
    fn stream_position(&mut self) -> std::io::Result<u64> {
        match self {
            StreamData::File(f) => f.stream_position(),
            _ => Err(std::io::Error::from_raw_os_error(libc::ESPIPE)),
        }
    }
}

pub struct Stream {
    pub data: StreamData,
    pub path: ZStr,
    pub mode: ZStr,
    pub readable: bool,
    pub writable: bool,
    /// set once a read returned 0 bytes (PHP feof semantics)
    pub eof: bool,
}

impl Stream {
    /// Read up to `n` bytes. Returns None on a hard error.
    pub fn read_some(&mut self, n: usize) -> Option<Vec<u8>> {
        let mut buf = vec![0u8; n];
        let got = match &mut self.data {
            StreamData::File(f) => f.read(&mut buf),
            StreamData::Stdin => std::io::stdin().read(&mut buf),
            StreamData::PipeRead(p) => p.read(&mut buf),
            _ => return None,
        };
        match got {
            Ok(0) => {
                self.eof = true;
                Some(Vec::new())
            }
            Ok(k) => {
                buf.truncate(k);
                Some(buf)
            }
            Err(_) => None,
        }
    }

    /// Read exactly up to `n` bytes, looping like `fread`.
    pub fn read_exact_up_to(&mut self, n: usize) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        while out.len() < n {
            match self.read_some(n - out.len()) {
                Some(b) if b.is_empty() => break,
                Some(b) => out.extend_from_slice(&b),
                None => return None,
            }
        }
        Some(out)
    }

    /// `fgets`: up to `len - 1` bytes, stopping after an inclusive `\n`.
    pub fn read_line(&mut self, len: usize) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        while out.len() + 1 < len {
            match self.read_some(1) {
                Some(b) if b.is_empty() => break,
                Some(b) => {
                    let nl = b[0] == b'\n';
                    out.extend_from_slice(&b);
                    if nl {
                        break;
                    }
                }
                None => return None,
            }
        }
        Some(out)
    }

    pub fn write(&mut self, data: &[u8], vm: &mut Vm) -> Option<usize> {
        match &mut self.data {
            StreamData::File(f) => f.write_all(data).ok().map(|_| data.len()),
            StreamData::Stdout => {
                vm.output_write(data);
                Some(data.len())
            }
            StreamData::Stderr => {
                // php's stderr stream is unbuffered (plain_wrapper flush)
                let mut err = std::io::stderr().lock();
                let _ = err.write_all(data);
                let _ = err.flush();
                Some(data.len())
            }
            StreamData::PipeWrite(p) => p.write_all(data).ok().map(|_| data.len()),
            _ => None,
        }
    }

    pub fn seek(&mut self, offset: i64, whence: i64) -> bool {
        let pos = match whence {
            0 => SeekFrom::Start(offset as u64),
            1 => SeekFrom::Current(offset),
            2 => SeekFrom::End(offset),
            _ => return false,
        };
        if self.data.seek(pos).is_ok() {
            self.eof = false;
            true
        } else {
            false
        }
    }

    pub fn tell(&mut self) -> Option<u64> {
        self.data.stream_position().ok()
    }

    pub fn flush(&mut self) -> bool {
        match &mut self.data {
            StreamData::File(f) => f.flush().is_ok(),
            StreamData::PipeWrite(p) => p.flush().is_ok(),
            StreamData::Stdout | StreamData::Stderr => true,
            _ => false,
        }
    }

    pub fn truncate(&mut self, size: u64) -> bool {
        match &mut self.data {
            StreamData::File(f) => f.set_len(size).is_ok(),
            _ => false,
        }
    }
}

pub struct ProcessData {
    pub child: std::process::Child,
    pub command: Vec<u8>,
    pub cached: bool,
    pub running: bool,
    pub signaled: bool,
    pub stopped: bool,
    pub exitcode: i64,
    pub termsig: i64,
    pub stopsig: i64,
}

pub enum ResourceKind {
    Stream(Stream),
    Process(ProcessData),
    Closed,
}

pub struct Resource {
    pub id: i64,
    pub kind: RefCell<ResourceKind>,
}

impl Resource {
    pub fn is_closed(&self) -> bool {
        matches!(*self.kind.borrow(), ResourceKind::Closed)
    }
    pub fn type_name(&self) -> &'static str {
        match &*self.kind.borrow() {
            ResourceKind::Stream(_) => "stream",
            ResourceKind::Process(_) => "process",
            ResourceKind::Closed => "Unknown",
        }
    }
}

/// Allocate a resource id and wrap it as a zval.
pub fn make_resource(vm: &mut Vm, kind: ResourceKind) -> Zval {
    let id = vm.next_resource_id;
    vm.next_resource_id += 1;
    Zval::Resource(Rc::new(Resource {
        id,
        kind: RefCell::new(kind),
    }))
}

/// Borrow the stream inside a resource zval, or raise the PHP error.
pub fn stream_of<'a>(vm: &mut Vm, v: &'a Zval) -> Option<std::cell::RefMut<'a, Stream>> {
    let Zval::Resource(r) = v else {
        vm.arg_type_error(
            1,
            &format!("must be of type resource, {} given", v.value_name()),
        );
        return None;
    };
    if !matches!(*r.kind.borrow(), ResourceKind::Stream(_)) {
        vm.arg_type_error(1, "must be an open stream resource");
        return None;
    }
    Some(std::cell::RefMut::map(r.kind.borrow_mut(), |k| match k {
        ResourceKind::Stream(s) => s,
        _ => unreachable!(),
    }))
}

//! main/streams/filter.c, ext/standard/filters.c, ext/zlib/zlib_filter.c and
//! ext/standard/user_filters.c: the stream filter chain and the built-in
//! filters it dispatches to.

use crate::args::Arguments as CallArgs;
use std::cell::RefCell;
use std::rc::Rc;

use crate::array::ZArray;
use crate::zval::{ZRef, ZStr, Zval};

pub const PSFS_ERR_FATAL: i64 = 0;
pub const PSFS_FEED_ME: i64 = 1;
pub const PSFS_PASS_ON: i64 = 2;

pub const PSFS_FLAG_NORMAL: i64 = 0;
pub const PSFS_FLAG_FLUSH_INC: i64 = 1;
pub const PSFS_FLAG_FLUSH_CLOSE: i64 = 2;

/// `php_stream_bucket` (main/streams/filter.c:69).
pub struct Bucket {
    pub buf: Vec<u8>,
}

/// A bucket brigade (`php_stream_bucket_brigade`): the ordered list of buckets
/// a filter callback moves data with. The C list is doubly linked; an ordered
/// vector has the same append/prepend/unlink semantics for our uses.
#[derive(Default)]
pub struct Brigade {
    pub buckets: Vec<Rc<RefCell<Bucket>>>,
}

impl Brigade {
    pub fn push(&mut self, b: Rc<RefCell<Bucket>>) {
        self.buckets.push(b);
    }
    pub fn prepend(&mut self, b: Rc<RefCell<Bucket>>) {
        self.buckets.insert(0, b);
    }
    /// `php_stream_bucket_append` no-ops when the bucket is already the tail
    /// (the bug #35916 workaround, filter.c:170).
    pub fn append(&mut self, b: Rc<RefCell<Bucket>>) {
        if self.buckets.last().is_some_and(|t| Rc::ptr_eq(t, &b)) {
            return;
        }
        self.buckets.push(b);
    }
}

/// `php_stream_filter` (main/streams/php_stream_filter_api.h:42).
pub struct Filter {
    /// Bytes accepted by the first filter in the last write invocation.
    pub consumed: usize,
    /// Input retained by this user filter after PSFS_FEED_ME. It must not
    /// travel through upstream filters again.
    pub pending: Brigade,
    pub kind: Kind,
    /// the filter name as requested, for the "Stream filter (%s)" warnings
    pub name: String,
    /// which chain this filter sits on
    pub chain: Chain,
    /// the stream the filter is attached to (filter->chain->stream); weak so
    /// the stream owning the filter does not keep itself alive
    pub stream: Option<std::rc::Weak<crate::resource::Resource>>,
    /// the filter resource a `stream_filter_append` returned (filter->res):
    /// the stream's destructor closes it (streams.c:571)
    pub res: Option<std::rc::Weak<crate::resource::Resource>>,
    /// set while the enclosing stream is freed: `$this->stream` is null then
    /// (user_filters.c:159)
    pub stream_gone: std::cell::Cell<bool>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Chain {
    Read,
    Write,
}

/// Direction-specific stream lock, independent of the stream's RefCell borrow.
/// Nested applications preserve the outer lock on every return path.
pub struct ChainGuard {
    stream: Option<Rc<crate::resource::Resource>>,
    mask: u8,
    saved: u8,
}

impl Drop for ChainGuard {
    fn drop(&mut self) {
        if let Some(r) = &self.stream {
            r.no_filter_remove
                .set((r.no_filter_remove.get() & !self.mask) | self.saved);
        }
    }
}

pub fn lock_chain(chain: &[Rc<RefCell<Filter>>]) -> ChainGuard {
    let (stream, mask) = match chain.first() {
        Some(f) => {
            let f = f.borrow();
            (
                f.stream.as_ref().and_then(|r| r.upgrade()),
                if f.chain == Chain::Read { 1 } else { 2 },
            )
        }
        None => (None, 0),
    };
    let saved = stream.as_ref().map_or(0, |r| {
        let old = r.no_filter_remove.get();
        r.no_filter_remove.set(old | mask);
        old & mask
    });
    ChainGuard {
        stream,
        mask,
        saved,
    }
}

pub fn removal_locked(f: &Rc<RefCell<Filter>>) -> bool {
    let f = f.borrow();
    let mask = if f.chain == Chain::Read { 1 } else { 2 };
    f.stream
        .as_ref()
        .and_then(|r| r.upgrade())
        .is_some_and(|r| r.no_filter_remove.get() & mask != 0)
}

/// The filter bodies this engine implements.
pub enum Kind {
    /// string.rot13 / string.toupper / string.tolower (filters.c:30-145)
    Str(StrFilter),
    /// convert.* / zlib.* (filters.c:1560, zlib_filter.c:318)
    Conv(Box<super::conv::Conv>),
    /// dechunk (filters.c:1872): only ever a read filter
    Dechunk(crate::builtins::http::Dechunk),
    /// consumed (filters.c:1651)
    Consumed { consumed: i64, offset: Option<i64> },
    /// bzip2.compress / bzip2.decompress (bz2_filter.c)
    #[cfg(feature = "ext-bz2")]
    Bz(Box<super::bz2::Bz2Filter>),
    /// convert.iconv.* (ext/iconv/iconv.c): a whole-buffer conversion with a
    /// 128-byte stub for a character split across two buckets
    Iconv(Box<super::iconv::StreamFilter>),
    /// lzf.compress / lzf.decompress (PECL LZF filter.c)
    #[cfg(all(not(target_os = "wasi"), feature = "ext-lzf"))]
    Lzf(Box<super::compression::lzf::LzfFilter>),
    /// a class registered with stream_filter_register() (user_filters.c:196)
    User {
        class: ZStr,
        obj: Option<crate::object::ZObj>,
    },
}

#[derive(Clone, Copy, PartialEq)]
pub enum StrFilter {
    Rot13,
    ToUpper,
    ToLower,
}

impl StrFilter {
    /// `php_strtr` with the fixed tables in ext/standard/filters.c.
    fn apply(&self, buf: &mut [u8]) {
        for b in buf.iter_mut() {
            let c = *b;
            *b = match self {
                StrFilter::Rot13 => match c {
                    b'a'..=b'z' => b'a' + (c - b'a' + 13) % 26,
                    b'A'..=b'Z' => b'A' + (c - b'A' + 13) % 26,
                    _ => c,
                },
                StrFilter::ToUpper => c.to_ascii_uppercase(),
                StrFilter::ToLower => c.to_ascii_lowercase(),
            };
        }
    }
}

/// The filter factories a stock build registers, in `stream_get_filters()`
/// order.
pub const BUILTIN_FILTERS: &[&str] = &[
    "zlib.*",
    "bzip2.*",
    "convert.iconv.*",
    "string.rot13",
    "string.toupper",
    "string.tolower",
    "convert.*",
    "consumed",
    "dechunk",
    #[cfg(all(not(target_os = "wasi"), feature = "ext-lzf"))]
    "lzf.compress",
    #[cfg(all(not(target_os = "wasi"), feature = "ext-lzf"))]
    "lzf.decompress",
];

fn builtin_available(vm: &crate::vm::Vm, name: &str) -> bool {
    let owner = match name {
        "zlib.*" => "zlib",
        "bzip2.*" => "bz2",
        "convert.iconv.*" => "iconv",
        #[cfg(all(not(target_os = "wasi"), feature = "ext-lzf"))]
        "lzf.compress" | "lzf.decompress" => {
            return vm.extension_registry().in_tree_enabled(b"lzf");
        }
        _ => "standard",
    };
    vm.extension_registry().builtin_enabled(owner.as_bytes())
}

/// `php_stream_filter_create` (filter.c:219): an exact factory, else the
/// dotted wildcard walk from the rightmost period.
pub fn match_factory(vm: &crate::vm::Vm, name: &str) -> Option<String> {
    let known = |n: &str| {
        (BUILTIN_FILTERS.contains(&n) && builtin_available(vm, n))
            || vm
                .ext
                .registered_filters
                .iter()
                .any(|r| r.as_bytes() == n.as_bytes())
    };
    if known(name) {
        return Some(name.to_string());
    }
    let mut end = name.len();
    while let Some(dot) = name[..end].rfind('.') {
        let wild = format!("{}.*", &name[..dot]);
        if known(&wild) {
            return Some(wild);
        }
        end = dot;
    }
    None
}

/// `stream_get_filters()` (user_filters.c:487).
pub fn filter_list(vm: &crate::vm::Vm) -> ZArray {
    filter_names(vm).map(Zval::Str).collect()
}

pub(super) fn filter_names(vm: &crate::vm::Vm) -> impl Iterator<Item = ZStr> {
    BUILTIN_FILTERS
        .iter()
        .copied()
        .filter(|name| builtin_available(vm, name))
        .map(ZStr::from)
        .chain(vm.ext.registered_filters.iter().cloned())
}

/// Build a filter for `name`; None means `php_stream_filter_create` returns
/// NULL (the caller raises "Unable to create or locate filter").
pub fn create(
    vm: &mut crate::vm::Vm,
    name: &str,
    factory: &str,
    params: &Zval,
    chain: Chain,
) -> Option<Filter> {
    let kind = if factory == "string.rot13" {
        Kind::Str(StrFilter::Rot13)
    } else if factory == "string.toupper" {
        Kind::Str(StrFilter::ToUpper)
    } else if factory == "string.tolower" {
        Kind::Str(StrFilter::ToLower)
    } else if factory == "convert.*" {
        // filters.c:1564: a non-array parameter (an explicit null included) is
        // a warning and a failed creation, before the codec is chosen
        if !matches!(params, Zval::Arr(_) | Zval::Undef) {
            let fname = vm.current_function_name();
            vm.warn(format!(
                "{fname}(): Stream filter ({name}): invalid filter parameter"
            ));
            return None;
        }
        Kind::Conv(Box::new(super::conv::Conv::from_params(name, params)?))
    } else if factory == "zlib.*" && builtin_available(vm, factory) {
        #[cfg(feature = "ext-zlib")]
        {
            Kind::Conv(Box::new(super::conv::Conv::zlib(vm, name, params)?))
        }
        #[cfg(not(feature = "ext-zlib"))]
        {
            return None;
        }
    } else if factory == "dechunk" {
        Kind::Dechunk(crate::builtins::http::Dechunk::for_filter())
    } else if factory == "consumed" {
        Kind::Consumed {
            consumed: 0,
            offset: None,
        }
    } else if factory == "bzip2.*" && builtin_available(vm, factory) {
        #[cfg(feature = "ext-bz2")]
        {
            let f = super::bz2::create_filter(vm, name, params)?;
            Kind::Bz(Box::new(f))
        }
        #[cfg(not(feature = "ext-bz2"))]
        {
            return None;
        }
    } else if factory == "convert.iconv.*" && builtin_available(vm, factory) {
        // php_iconv_stream_filter_factory_create: the name must carry
        // "convert.iconv." then "from[/|.]to"; iconv_open decides the rest
        Kind::Iconv(Box::new(super::iconv::StreamFilter::create(name)?))
    } else if (factory == "lzf.compress" || factory == "lzf.decompress")
        && builtin_available(vm, factory)
    {
        #[cfg(all(not(target_os = "wasi"), feature = "ext-lzf"))]
        {
            Kind::Lzf(Box::new(super::compression::lzf::LzfFilter::create(name)?))
        }
        #[cfg(not(all(not(target_os = "wasi"), feature = "ext-lzf")))]
        {
            return None;
        }
    } else {
        let class = filter_class(vm, name)?;
        // user_filter_factory_create (user_filters.c:283): instantiate, fill
        // $filtername/$params, then run onCreate; a false return kills it
        let ce = vm.find_class(class.as_bytes())?;
        let obj = vm.instantiate(&ce)?;
        let scope = Some(ce.clone());
        vm.write_property_scoped(
            &obj,
            &ZStr::from("filtername"),
            Zval::Str(ZStr::from(name)),
            scope.as_ref(),
            false,
        );
        let params = if params.is_null() {
            Zval::Null
        } else {
            params.clone()
        };
        vm.write_property_scoped(&obj, &ZStr::from("params"), params, scope.as_ref(), false);
        if let Some(f) = ce.methods.get(&b"oncreate"[..]).cloned() {
            let r = vm.call_method_func(obj.clone(), f, Vec::new());
            if vm.exception.is_some() {
                return None;
            }
            if matches!(r, Some(Zval::Bool(false))) {
                return None;
            }
        }
        Kind::User {
            class,
            obj: Some(obj),
        }
    };
    Some(Filter {
        consumed: 0,
        pending: Brigade::default(),
        kind,
        name: name.to_string(),
        chain,
        stream: None,
        res: None,
        stream_gone: std::cell::Cell::new(false),
    })
}

/// Run the whole chain over one buffer (streams.c:585): filter 1 to N, each
/// one consuming the previous brigade. `closing` sets PSFS_FLAG_FLUSH_CLOSE so
/// the stateful codecs emit their tail.
pub fn run_chain(
    vm: &mut crate::vm::Vm,
    chain: &[Rc<RefCell<Filter>>],
    data: Vec<u8>,
    closing: bool,
) -> Vec<u8> {
    let flags = if closing {
        PSFS_FLAG_FLUSH_CLOSE
    } else {
        PSFS_FLAG_NORMAL
    };
    run_chain_status(vm, chain, data, flags).map_or_else(Vec::new, |(out, _)| out)
}

/// Output and bytes consumed by the first filter. None is PSFS_ERR_FATAL.
pub fn run_chain_status(
    vm: &mut crate::vm::Vm,
    chain: &[Rc<RefCell<Filter>>],
    data: Vec<u8>,
    flags: i64,
) -> Option<(Vec<u8>, usize)> {
    let _guard = lock_chain(chain);
    let mut brig = Brigade::default();
    // streams.c:591: no bucket is made for an empty read, so a flushing
    // round hands the chain an empty brigade
    if !data.is_empty() {
        brig.push(Rc::new(RefCell::new(Bucket { buf: data })));
    }
    let mut consumed = 0;
    for (index, f) in chain.iter().enumerate() {
        f.borrow_mut().consumed = brig.buckets.iter().map(|b| b.borrow().buf.len()).sum();
        let (status, out) = run_one(vm, f, brig, flags);
        if index == 0 {
            consumed = f.borrow().consumed;
        }
        match status {
            PSFS_PASS_ON => brig = out,
            // FEED_ME discards whatever the filter appended
            PSFS_FEED_ME => return Some((Vec::new(), consumed)),
            _ => return None,
        }
    }
    Some((
        brig.buckets
            .into_iter()
            .flat_map(|b| std::mem::take(&mut b.borrow_mut().buf))
            .collect(),
        consumed,
    ))
}

/// `_php_stream_filter_flush` (filter.c:402): each stateful filter emits what
/// it holds. FEED_ME means the data was flushed far enough. The bytes the last
/// filter passes on are returned: the read chain appends them to the read
/// buffer, the write chain writes them to the stream (filter.c:452).
pub fn flush_chain(
    vm: &mut crate::vm::Vm,
    chain: &[Rc<RefCell<Filter>>],
    flags: i64,
    reset_after_first: bool,
) -> Option<Vec<u8>> {
    let _guard = lock_chain(chain);
    let mut brig = Brigade::default();
    let mut flags = flags;
    for f in chain {
        let (status, out) = run_one(vm, f, brig, flags);
        if status == PSFS_FEED_ME {
            return Some(Vec::new());
        }
        if status != PSFS_PASS_ON {
            return None;
        }
        brig = out;
        // filter.c:433 (stream_filter_remove only): downstream sees NORMAL.
        // The flush/close paths (_php_stream_write_filtered) pass the same
        // flags to every filter, so a base64 tail is emitted on close.
        if reset_after_first {
            flags = PSFS_FLAG_NORMAL;
        }
    }
    Some(
        brig.buckets
            .into_iter()
            .flat_map(|b| std::mem::take(&mut b.borrow_mut().buf))
            .collect(),
    )
}

/// `_php_stream_filter_flush` walks from the filter to the end of its chain.
pub fn downstream(f: &Rc<RefCell<Filter>>) -> Vec<Rc<RefCell<Filter>>> {
    let one = vec![f.clone()];
    let Some(res) = f.borrow().stream.as_ref().and_then(|w| w.upgrade()) else {
        return one;
    };
    let chain = f.borrow().chain;
    let Some(s) = res.borrow_stream() else {
        return one;
    };
    let list = match chain {
        Chain::Read => &s.read_filters,
        Chain::Write => &s.write_filters,
    };
    match list.iter().position(|x| Rc::ptr_eq(x, f)) {
        Some(i) => list[i..].to_vec(),
        None => one,
    }
}

/// `_php_stream_filter_remove` (filter.c:452): unlink the filter from its
/// chain so later reads and writes no longer run it.
pub fn unlink(f: &Rc<RefCell<Filter>>) {
    let Some(res) = f.borrow().stream.as_ref().and_then(|w| w.upgrade()) else {
        return;
    };
    let chain = f.borrow().chain;
    let Some(mut s) = res.borrow_stream() else {
        return;
    };
    let list = match chain {
        Chain::Read => &mut s.read_filters,
        Chain::Write => &mut s.write_filters,
    };
    list.retain(|x| !Rc::ptr_eq(x, f));
}

/// Close every user filter of a stream that is going away (userfilter_dtor).
pub fn close_chain(vm: &mut crate::vm::Vm, chain: &[Rc<RefCell<Filter>>]) {
    for f in chain {
        close_user(vm, f);
    }
}

fn run_one(
    vm: &mut crate::vm::Vm,
    f: &Rc<RefCell<Filter>>,
    input: Brigade,
    flags: i64,
) -> (i64, Brigade) {
    // a user filter calls back into userland, so it must not run under the
    // filter's borrow (the callback may even remove the filter)
    if matches!(f.borrow().kind, Kind::User { .. }) {
        return run_user(vm, f, input, flags);
    }
    // filters.c:1352's warning names the filter
    let filter_name = f.borrow().name.clone();
    let mut filter = f.borrow_mut();
    match &mut filter.kind {
        Kind::Str(s) => {
            let mut out = Brigade::default();
            for b in input.buckets {
                s.apply(&mut b.borrow_mut().buf);
                out.push(b);
            }
            (PSFS_PASS_ON, out)
        }
        Kind::Conv(c) => {
            let finish = flags & PSFS_FLAG_FLUSH_CLOSE != 0;
            let mut out = Brigade::default();
            // a flushing round carries no bucket, but zlib still has to run
            // its "Spit it out!" pass (zlib_filter.c:250)
            let buckets = if input.buckets.is_empty() && flags != PSFS_FLAG_NORMAL {
                vec![Rc::new(RefCell::new(Bucket { buf: Vec::new() }))]
            } else {
                input.buckets
            };
            for b in buckets {
                let mut buf = Vec::new();
                let mut ok = c.convert_flags(&b.borrow().buf, &mut buf, flags);
                // zlib's own flush pass is part of convert_flags; the other
                // codecs still need theirs
                if finish && ok && !c.is_zlib() {
                    ok = c.flush(&mut buf);
                }
                // zlib_filter.c:86 logs "zlib: %s" as a notice, then the
                // stream read fails
                if let Some(msg) = c.error.take() {
                    drop(filter);
                    // php_error_docref names the running user function (fread)
                    let fname = vm.current_function_name();
                    vm.notice(format!("{fname}(): zlib: {msg}"));
                    return (PSFS_ERR_FATAL, out);
                }
                if c.invalid_seq {
                    // filters.c:1352: the warning names the filter, then the
                    // round fails (strfilter_convert_filter returns FATAL)
                    c.invalid_seq = false;
                    drop(filter);
                    let fname = vm.current_function_name();
                    vm.warn(format!(
                        "{fname}(): Stream filter ({filter_name}): invalid byte sequence"
                    ));
                    return (PSFS_ERR_FATAL, out);
                }
                if !ok {
                    return (PSFS_ERR_FATAL, out);
                }
                out.push(Rc::new(RefCell::new(Bucket { buf })));
            }
            (PSFS_PASS_ON, out)
        }
        Kind::Iconv(c) => {
            let mut out = Brigade::default();
            // iconv.c:2588 processes every bucket, then a non-NORMAL round
            // flushes the stub (iconv.c:2606 passes NULL). A leftover byte
            // is "invalid multibyte sequence" and the whole round is FATAL,
            // so bytes already converted in this call are not passed on.
            let flush = flags != PSFS_FLAG_NORMAL;
            let mut buf = Vec::new();
            let mut ok = true;
            for b in &input.buckets {
                ok = c.convert(&b.borrow().buf, &mut buf, vm);
                if !ok {
                    break;
                }
            }
            if ok && flush {
                ok = c.flush(&mut buf, vm);
            }
            if !ok {
                return (PSFS_ERR_FATAL, Brigade::default());
            }
            out.push(Rc::new(RefCell::new(Bucket { buf })));
            (PSFS_PASS_ON, out)
        }
        Kind::Dechunk(d) => {
            let mut out = Brigade::default();
            for b in input.buckets {
                let data = d.feed(&b.borrow().buf);
                out.push(Rc::new(RefCell::new(Bucket { buf: data })));
            }
            (PSFS_PASS_ON, out)
        }
        Kind::Consumed { consumed, offset } => {
            let mut n = 0;
            let mut out = Brigade::default();
            for b in input.buckets {
                n += b.borrow().buf.len() as i64;
                out.push(b);
            }
            let _ = offset;
            *consumed += n;
            (PSFS_PASS_ON, out)
        }
        #[cfg(feature = "ext-bz2")]
        Kind::Bz(b) => {
            // a flushing round carries no bucket, but the codecs still run
            // their "Spit it out!" pass (bz2_filter.c:151, 316)
            let buckets = if input.buckets.is_empty() && flags != PSFS_FLAG_NORMAL {
                vec![Rc::new(RefCell::new(Bucket { buf: Vec::new() }))]
            } else {
                input.buckets
            };
            let mut out = Brigade::default();
            for bucket in buckets {
                let (status, data) = b.run(&bucket.borrow().buf, flags);
                if !data.is_empty() {
                    out.push(Rc::new(RefCell::new(Bucket { buf: data })));
                }
                // bz2_filter.c:124: "Something bad happened" is a notice
                if b.notice {
                    b.notice = false;
                    let fname = vm.current_function_name();
                    vm.notice(format!("{fname}(): bzip2 decompression failed"));
                }
                if status == PSFS_ERR_FATAL {
                    return (PSFS_ERR_FATAL, out);
                }
                if status == PSFS_PASS_ON {
                    // the C filter returns immediately on its early
                    // PSFS_PASS_ON (empty outbuf at STREAM_END)
                    return (PSFS_PASS_ON, out);
                }
            }
            (PSFS_FEED_ME, out)
        }
        #[cfg(all(not(target_os = "wasi"), feature = "ext-lzf"))]
        Kind::Lzf(filter) => super::compression::lzf::run_filter(filter, &input, flags),
        Kind::User { .. } => unreachable!(),
    }
}

/// `userfilter_filter` (user_filters.c:196): hand the brigades to the class's
/// `filter()` and take back what it appended to `$out`.
fn run_user(
    vm: &mut crate::vm::Vm,
    f: &Rc<RefCell<Filter>>,
    input: Brigade,
    flags: i64,
) -> (i64, Brigade) {
    let (obj, class) = match &f.borrow().kind {
        Kind::User {
            obj: Some(o),
            class,
        } => (o.clone(), class.clone()),
        _ => return (PSFS_ERR_FATAL, Brigade::default()),
    };
    let Some(method) = obj.ce().methods.get(&b"filter"[..]).cloned() else {
        return (PSFS_ERR_FATAL, Brigade::default());
    };
    // user_filters.c:155: the class's `$stream` hook gets the live stream
    let name = ZStr::from("stream");
    // user_filters.c:148: the stream must not be closed from inside the
    // callback, only a warning is raised
    let held = f.borrow().stream.as_ref().and_then(|w| w.upgrade());
    let saved_nofclose = held.as_ref().map(|r| r.no_fclose.replace(true));
    // has_property(PROPERTY_EXISTS) counts a dynamic property too
    let has_stream = obj.ce().props.contains_key(&name)
        || obj
            .dyn_props
            .borrow()
            .as_ref()
            .is_some_and(|d| d.get_str(&name).is_some());
    if has_stream {
        let res = match f.borrow().stream_gone.get() {
            true => None,
            false => held.clone(),
        };
        let v = match res {
            Some(r) => Zval::Resource(r),
            None => Zval::Null,
        };
        let scope = obj.ce().clone();
        vm.write_property_scoped(&obj, &name, v, Some(&scope), false);
        if vm.exception.is_some() {
            if !input.buckets.is_empty() {
                vm.warn(format!(
                    "{}(): Unprocessed filter buckets remaining on input brigade",
                    docref_name(vm)
                ));
            }
            if let (Some(r), Some(s)) = (&held, saved_nofclose) {
                r.no_fclose.set(s);
            }
            return (PSFS_ERR_FATAL, Brigade::default());
        }
    }
    let mut pending = std::mem::take(&mut f.borrow_mut().pending);
    pending.buckets.extend(input.buckets);
    let brig_in = Rc::new(RefCell::new(pending));
    let brig_out = Rc::new(RefCell::new(Brigade::default()));
    let consumed = ZRef::new(Zval::Long(0));
    let args = vec![
        crate::resource::make_resource(vm, crate::resource::ResourceKind::Brigade(brig_in.clone())),
        crate::resource::make_resource(
            vm,
            crate::resource::ResourceKind::Brigade(brig_out.clone()),
        ),
        Zval::Ref(consumed.clone()),
        Zval::Bool(flags & PSFS_FLAG_FLUSH_CLOSE != 0),
    ];
    let ret = vm.call_method_func(obj.clone(), method, args);
    f.borrow_mut().consumed = crate::vm::ops::to_long(&consumed.get()).max(0) as usize;
    let status = match ret {
        Some(v) => crate::vm::ops::to_long(&v),
        None if vm.exception.is_some() => PSFS_ERR_FATAL,
        None => {
            vm.warn(format!(
                "{}(): Failed to call filter function",
                docref_name(vm)
            ));
            PSFS_ERR_FATAL
        }
    };
    if status == PSFS_FEED_ME && flags & PSFS_FLAG_FLUSH_CLOSE == 0 {
        let buckets = std::mem::take(&mut brig_in.borrow_mut().buckets);
        f.borrow_mut().pending.buckets = buckets
            .into_iter()
            .map(|b| {
                // php_stream_bucket_make_writeable detaches shared buckets before
                // retaining them beyond this callback.
                if Rc::strong_count(&b) > 1 {
                    Rc::new(RefCell::new(Bucket {
                        buf: b.borrow().buf.clone(),
                    }))
                } else {
                    b
                }
            })
            .collect();
    } else if !brig_in.borrow().buckets.is_empty() {
        vm.warn(format!(
            "{}(): Unprocessed filter buckets remaining on input brigade",
            docref_name(vm)
        ));
        // The warning handler may have appended more buckets to the input.
        brig_in.borrow_mut().buckets.clear();
    }
    // user_filters.c:224: the hook is nulled again, so onClose() sees null
    if has_stream {
        let scope = obj.ce().clone();
        vm.write_property_scoped(&obj, &name, Zval::Null, Some(&scope), false);
    }
    let _ = class;
    if let (Some(r), Some(s)) = (&held, saved_nofclose) {
        r.no_fclose.set(s);
    }
    let out = if status == PSFS_PASS_ON {
        std::mem::take(&mut brig_out.borrow_mut().buckets)
    } else {
        brig_out.borrow_mut().buckets.clear();
        Vec::new()
    };
    (status, Brigade { buckets: out })
}

/// `php_error_docref`'s "function():" prefix: the running function, or "main"
/// at file scope (`get_active_function_name` is NULL there).
fn docref_name(vm: &crate::vm::Vm) -> String {
    if let Some(op) = vm.frames.last().and_then(|f| {
        f.oa.as_ref()
            .and_then(|oa| oa.ops.get((f.ip as usize).saturating_sub(1)))
    }) && op.code == crate::opcode::Opcode::IncludeOrEval
    {
        return match op.ext {
            1 => "include",
            2 => "include_once",
            3 => "require",
            4 => "require_once",
            _ => "main",
        }
        .into();
    }
    match vm.frames.last() {
        Some(f)
            if f.flags
                & (crate::vm::fflags::MAIN
                    | crate::vm::fflags::INCLUDE
                    | crate::vm::fflags::EVAL)
                == 0 =>
        {
            crate::vm::errors::func_display_name(&f.func)
        }
        _ => "main".into(),
    }
}

/// `userfilter_dtor` (user_filters.c:107): `onClose()` before the object dies.
pub fn close_user(vm: &mut crate::vm::Vm, f: &Rc<RefCell<Filter>>) {
    let obj = match &f.borrow().kind {
        Kind::User { obj: Some(o), .. } => o.clone(),
        _ => return,
    };
    if let Some(m) = obj.ce().methods.get(&b"onclose"[..]).cloned() {
        let _ = vm.call_method_func(obj, m, Vec::new());
    }
}

/// The class a registered filter name instantiates, exact match first and then
/// the dotted wildcard walk (user_filters.c:283).
pub fn filter_class(vm: &crate::vm::Vm, name: &str) -> Option<ZStr> {
    let find = |n: &str| {
        vm.ext
            .filter_classes
            .iter()
            .find(|(k, _)| k.as_bytes() == n.as_bytes())
            .map(|(_, c)| c.clone())
    };
    if let Some(c) = find(name) {
        return Some(c);
    }
    let mut end = name.len();
    while let Some(dot) = name[..end].rfind('.') {
        if let Some(c) = find(&format!("{}.*", &name[..dot])) {
            return Some(c);
        }
        end = dot;
    }
    None
}

/// `stream_filter_register` (user_filters.c:526).
pub fn register_filter(vm: &mut crate::vm::Vm, name: &ZStr, class: &ZStr) -> bool {
    let exists = |n: &[u8]| {
        vm.ext.registered_filters.iter().any(|r| r.as_bytes() == n)
            || BUILTIN_FILTERS
                .iter()
                .any(|f| f.as_bytes() == n && builtin_available(vm, f))
    };
    if exists(name.as_bytes()) {
        return false;
    }
    vm.ext.registered_filters.push(name.clone());
    vm.ext.filter_classes.push((name.clone(), class.clone()));
    true
}

/// The bucket a `StreamBucket` object wraps, via its `$bucket` resource.
pub fn bucket_of(vm: &mut crate::vm::Vm, o: &crate::object::ZObj) -> Option<Rc<RefCell<Bucket>>> {
    let v = vm.read_property(o, &ZStr::from("bucket"), None, false);
    let Zval::Resource(r) = v.deref() else {
        return None;
    };
    let k = r.kind.borrow();
    match &*k {
        crate::resource::ResourceKind::Bucket(b) => Some(b.clone()),
        _ => None,
    }
}

/// Copy a userland `$bucket->data = ...` back onto the bucket buffer
/// (user_filters.c:441).
pub fn sync_bucket_data(vm: &mut crate::vm::Vm, o: &crate::object::ZObj) {
    let Some(b) = bucket_of(vm, o) else { return };
    let d = vm.read_property(o, &ZStr::from("data"), None, false);
    if let Zval::Str(s) = d.deref() {
        b.borrow_mut().buf = s.as_bytes().to_vec();
    }
}

/// `php_user_filter::filter` (user_filters.c:40): the base class body reports
/// PSFS_ERR_FATAL, a subclass overrides it. Its "rrzb" ZPP still validates.
fn uf_filter(vm: &mut crate::vm::Vm, args: &mut CallArgs) -> Zval {
    for i in [1, 2] {
        let v = args.get(i - 1).as_deref().cloned().unwrap_or(Zval::Null);
        if !matches!(v, Zval::Resource(_)) {
            vm.arg_type_error(
                i,
                &format!("must be of type resource, {} given", v.value_name()),
            );
            return Zval::Null;
        }
    }
    Zval::Long(PSFS_ERR_FATAL)
}

fn uf_on_create(_vm: &mut crate::vm::Vm, _args: &mut CallArgs) -> Zval {
    Zval::Bool(true)
}

fn uf_on_close(_vm: &mut crate::vm::Vm, _args: &mut CallArgs) -> Zval {
    Zval::Null
}

pub static PHP_USER_FILTER: super::BuiltinClass = super::BuiltinClass::new(
    "php_user_filter",
    &[
        ("filter", uf_filter),
        ("oncreate", uf_on_create),
        ("onclose", uf_on_close),
    ],
);

pub static STREAM_BUCKET: super::BuiltinClass = super::BuiltinClass::new("streambucket", &[]);

//! The Phar front controller (phar_object.c).
use crate::args::Arguments;
use crate::array::{ArrayHandle, Key};
use crate::builtins::{arg, fs, highlight, streams};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::{Archive, path_is_magic_phar, stream};

const MUNG_NAMES: [&[u8]; 4] = [
    b"PHP_SELF",
    b"REQUEST_URI",
    b"SCRIPT_FILENAME",
    b"SCRIPT_NAME",
];

pub(super) fn mung_server(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Zval::Arr(names) = arg(args, 0).deref() else {
        return Zval::Null;
    };
    let error = match names.len() {
        0 => Some("No values passed"),
        1..=4 => {
            let mut error = None;
            for (_, value) in names.iter() {
                let Zval::Str(name) = &*value else {
                    error = Some("Non-string value passed");
                    break;
                };
                if let Some(index) = MUNG_NAMES.iter().position(|key| *key == name.as_bytes()) {
                    vm.ext.phar.server_variables |= 1 << index;
                }
            }
            error
        }
        _ => Some("Too many values passed"),
    };
    if let Some(error) = error {
        vm.throw_error("PharException", format!("{error} to Phar::mungServer(), expecting an array of any of these strings: PHP_SELF, REQUEST_URI, SCRIPT_FILENAME, SCRIPT_NAME"));
    }
    Zval::Null
}

struct Route {
    script: Vec<u8>,
    path: Vec<u8>,
    redirect_base: Vec<u8>,
}

fn server_initialized(vm: &Vm) -> bool {
    !vm.ini_on(b"auto_globals_jit") || vm.ext.phar.server_global_used.get()
}

impl Route {
    fn from_request(vm: &Vm, filename: &[u8]) -> Option<Self> {
        let request = vm.server_request.as_ref()?;
        if !matches!(
            vm.request_method.as_slice(),
            b"GET" | b"POST" | b"DELETE" | b"HEAD" | b"OPTIONS" | b"PATCH" | b"PUT"
        ) {
            return None;
        }
        let basename = filename.rsplit(|&byte| byte == b'/').next()?;
        if basename.is_empty() {
            return None;
        }
        let uri = request
            .server
            .iter()
            .rev()
            .find(|(key, _)| key == b"REQUEST_URI");
        let cgi = matches!(vm.sapi_name, "cgi" | "cgi-fcgi" | "fpm-fcgi" | "litespeed");
        if cgi {
            let server = if server_initialized(vm) {
                vm.var_get(0, b"_SERVER").map(|value| value.deref())
            } else {
                None
            };
            let field = |key: &[u8]| {
                if let Some(Zval::Arr(server)) = &server {
                    if let Some(Zval::Str(field)) = server.get_str(key).as_deref().map(Zval::deref)
                    {
                        return Some(field.as_bytes().to_vec());
                    }
                    return None;
                }
                request
                    .server
                    .iter()
                    .rev()
                    .find(|(name, _)| name == key)
                    .map(|(_, value)| value.clone())
            };
            let script = field(b"SCRIPT_NAME")?;
            if !script.windows(basename.len()).any(|part| part == basename) {
                return None;
            }
            let path = field(b"PATH_INFO").unwrap_or_default();
            let redirect_base = [&script[..], &path].concat();
            Some(Self {
                script,
                path,
                redirect_base,
            })
        } else {
            let (_, uri) = uri?;
            let end = uri
                .windows(basename.len())
                .position(|part| part == basename)?
                + basename.len();
            let script = uri[..end].to_vec();
            Some(Self {
                redirect_base: script.clone(),
                script,
                path: uri[end..]
                    .split(|&byte| byte == b'?')
                    .next()
                    .unwrap_or_default()
                    .to_vec(),
            })
        }
    }
}

fn rewrite_server(vm: &mut Vm, script: &[u8], entry: &[u8], url: &ZStr, suffix: &[u8]) {
    if !server_initialized(vm) {
        return;
    }
    let mask = vm.ext.phar.server_variables;
    fn replace(array: &mut crate::array::ZArray, key: &[u8], value: ZStr) {
        let old = array.query_str(key, Zval::clone);
        if let Some(old) = old {
            array.set(Key::from_bytes(key), Zval::Str(value));
            array.set(Key::from_bytes(&[b"PHAR_", key].concat()), old);
        }
    }
    let rewrite = |server: &mut ArrayHandle| {
        let array = ArrayHandle::make_mut(server);
        let has_suffix = array.query_str(b"PATH_INFO", |value| match value.deref() {
            Zval::Str(path) => path.as_bytes().starts_with(entry) && path.len() > entry.len(),
            _ => false,
        });
        if !suffix.is_empty() && has_suffix == Some(true) {
            replace(array, b"PATH_INFO", ZStr::from_slice(suffix));
        }
        replace(array, b"PATH_TRANSLATED", url.clone());
        for (index, &key) in MUNG_NAMES.iter().enumerate() {
            if mask & (1 << index) == 0 {
                continue;
            }
            let value = match key {
                b"SCRIPT_FILENAME" => Some(url.clone()),
                b"SCRIPT_NAME" => Some(ZStr::from_slice(entry)),
                _ => match array.get_str(key).as_deref().map(Zval::deref) {
                    Some(Zval::Str(value)) => value
                        .as_bytes()
                        .strip_prefix(script)
                        .filter(|rest| !rest.is_empty())
                        .map(ZStr::from_slice),
                    _ => None,
                },
            };
            if let Some(value) = value {
                replace(array, key, value);
            }
        }
    };
    vm.var_update(0, b"_SERVER", |slot| match slot {
        Zval::Arr(server) => rewrite(server),
        Zval::Ref(reference) => {
            if let Zval::Arr(mut server) = reference.get() {
                rewrite(&mut server);
                reference.set(Zval::Arr(server));
            }
        }
        _ => {}
    });
}

enum Action {
    Php,
    Highlight,
    Static(ZStr),
}

fn action(entry: &[u8], args: &Arguments) -> Result<Action, &'static str> {
    let Some(dot) = entry.iter().rposition(|&byte| byte == b'.') else {
        return Ok(Action::Static(ZStr::from_slice(b"text/plain")));
    };
    let ext = &entry[dot + 1..];
    if let Zval::Arr(types) = arg(args, 3).deref()
        && let Some(value) = types.get_str(ext)
    {
        return match &*value {
            Zval::Long(0) => Ok(Action::Php),
            Zval::Long(1) => Ok(Action::Highlight),
            Zval::Str(mime) => Ok(Action::Static(mime.clone())),
            Zval::Long(_) => Err(
                "Unknown mime type specifier used, only Phar::PHP, Phar::PHPS and a mime type string are allowed",
            ),
            _ => Err(
                "Unknown mime type specifier used (not a string or int), only Phar::PHP, Phar::PHPS and a mime type string are allowed",
            ),
        };
    }
    let mime: &[u8] = match ext {
        b"php" | b"inc" => return Ok(Action::Php),
        b"phps" => return Ok(Action::Highlight),
        b"c" | b"cc" | b"cpp" | b"c++" | b"dtd" | b"h" | b"log" | b"rng" | b"txt" | b"xsd" => {
            b"text/plain"
        }
        b"avi" => b"video/avi",
        b"bmp" => b"image/bmp",
        b"css" => b"text/css",
        b"gif" => b"image/gif",
        b"htm" | b"html" | b"htmls" => b"text/html",
        b"ico" => b"image/x-ico",
        b"jpe" | b"jpg" | b"jpeg" => b"image/jpeg",
        b"js" => b"application/x-javascript",
        b"mid" | b"midi" => b"audio/midi",
        b"mod" => b"audio/mod",
        b"mov" => b"movie/quicktime",
        b"mp3" => b"audio/mp3",
        b"mpg" | b"mpeg" => b"video/mpeg",
        b"pdf" => b"application/pdf",
        b"png" => b"image/png",
        b"swf" => b"application/shockwave-flash",
        b"tif" | b"tiff" => b"image/tiff",
        b"wav" => b"audio/wav",
        b"xbm" => b"image/xbm",
        b"xml" => b"text/xml",
        _ => b"application/octet-stream",
    };
    Ok(Action::Static(ZStr::from_slice(mime)))
}

fn execute(vm: &mut Vm, url: &ZStr) {
    if !vm.included.contains(url)
        && let Some(source) = streams::open_for_read_include(vm, url, "Phar::webPhar")
    {
        vm.included.insert(url.clone());
        vm.included_order.push(url.clone());
        vm.exec_include(0, source.as_ref(), url, false);
    }
}

fn error_page(vm: &mut Vm, denied: bool) {
    let (status, title, message) = if denied {
        (
            "HTTP/1.0 403 Access Denied",
            "Access Denied",
            "403 - File Access Denied",
        )
    } else {
        (
            "HTTP/1.0 404 Not Found",
            "File Not Found",
            "404 - File Not Found",
        )
    };
    vm.header_op(status.as_bytes());
    vm.output_write(format!("<html>\n <head>\n  <title>{title}</title>\n </head>\n <body>\n  <h1>{message}</h1>\n </body>\n</html>").as_bytes());
    vm.exiting = true;
}

fn archive_file(archive: &Archive, name: &[u8]) -> bool {
    !path_is_magic_phar(name)
        && super::path_check(name).is_ok()
        && archive.find(name).is_some_and(|entry| !entry.is_dir)
}

pub(super) fn web_phar(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let (filename, _) = vm.current_location();
    let alias = arg(args, 0).deref();
    let cached = vm.ext.phar.lookup_fname(&filename);
    if cached.is_none() && !vm.halt_offsets.contains_key(&filename) {
        vm.throw_error(
            "PharException",
            "__HALT_COMPILER(); must be declared in a phar",
        );
        return Zval::Null;
    }
    if fs::check_open_basedir(vm, &filename) {
        return Zval::Null;
    }
    let alias = match &alias {
        Zval::Str(alias) => Some(alias.as_bytes()),
        _ => None,
    };
    let archive = match super::open_from_filename(vm, &filename, alias) {
        Ok(archive) => archive,
        Err(error) => {
            vm.throw_error("PharException", error);
            return Zval::Null;
        }
    };
    if cached.is_some()
        && let Some(alias) = alias.filter(|alias| !alias.is_empty())
        && let Err(error) = vm.ext.phar.register_runtime_alias(&archive, alias)
    {
        vm.throw_error("PharException", error);
        return Zval::Null;
    }
    let Some(mut route) = Route::from_request(vm, &filename) else {
        return Zval::Null;
    };
    let rewrite = arg(args, 4).deref();
    if !rewrite.is_null() {
        let result = vm.call_value(&rewrite, vec![Zval::from(route.path.clone())]);
        if vm.exception.is_some() || vm.exiting || vm.bailout {
            return Zval::Null;
        }
        match result.map(|value| value.deref()) {
            Some(Zval::Str(path)) => route.path = path.as_bytes().to_vec(),
            Some(Zval::Bool(_)) => {
                error_page(vm, true);
                return Zval::Null;
            }
            result => {
                let error = if result.is_none() {
                    "phar error: failed to call rewrite callback"
                } else {
                    "phar error: rewrite callback must return a string or false"
                };
                vm.throw_error("PharException", error);
                return Zval::Null;
            }
        }
    }

    let mut member = route.path.strip_prefix(b"/").unwrap_or(&route.path);
    let index = member.is_empty();
    let index_name;
    if index {
        index_name = arg(args, 1).deref();
        member = match &index_name {
            Zval::Str(name) if !name.is_empty() => name
                .as_bytes()
                .strip_prefix(b"/")
                .unwrap_or(name.as_bytes()),
            _ => b"index.php",
        };
    }
    let requested_len = member.len();
    if !index {
        while !archive_file(&archive.borrow(), member)
            && let Some(slash) = member.iter().rposition(|&byte| byte == b'/')
        {
            member = &member[..slash];
        }
    }
    if !archive_file(&archive.borrow(), member) {
        if let Zval::Str(fallback) = arg(args, 2).deref() {
            let fallback = fallback
                .as_bytes()
                .strip_prefix(b"/")
                .unwrap_or(fallback.as_bytes());
            if archive_file(&archive.borrow(), fallback) {
                let url = stream::entry_url(&archive.borrow(), fallback);
                execute(vm, &url);
                vm.exiting = true;
                return Zval::Null;
            }
        }
        error_page(vm, false);
        return Zval::Null;
    }
    if index {
        vm.header_op(b"HTTP/1.1 301 Moved Permanently");
        if !route.redirect_base.ends_with(b"/") {
            route.redirect_base.push(b'/');
        }
        vm.header_op(&[&b"Location: "[..], &route.redirect_base, member].concat());
        vm.exiting = true;
        return Zval::Null;
    }
    let url = stream::entry_url(&archive.borrow(), member);
    match action(member, args) {
        Ok(Action::Php) => {
            let entry = [&b"/"[..], member].concat();
            let suffix = &route.path[route.path.len() - (requested_len - member.len())..];
            rewrite_server(vm, &route.script, &entry, &url, suffix);
            let previous_dir = vm.ext.phar.entry_directory.take();
            execute(vm, &url);
            vm.ext.phar.entry_directory = previous_dir;
        }
        Ok(action) => {
            let Some(contents) = streams::open_for_read(vm, &url, "Phar::webPhar") else {
                return Zval::Null;
            };
            match action {
                Action::Highlight => vm.output_write(&highlight::highlight(vm, &contents)),
                Action::Static(mime) => {
                    vm.header_op(&[&b"Content-type: "[..], mime.as_bytes()].concat());
                    vm.header_op(format!("Content-length: {}", contents.len()).as_bytes());
                    vm.output_write(&contents);
                }
                Action::Php => unreachable!(),
            }
        }
        Err(error) => {
            vm.throw_error("PharException", error);
            return Zval::Null;
        }
    }
    if vm.exception.is_none() {
        vm.exiting = true;
    }
    Zval::Null
}

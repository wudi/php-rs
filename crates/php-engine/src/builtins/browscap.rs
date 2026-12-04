//! ext/standard/browscap.c: capability lookup with ordered parent inheritance.
use super::{arg, has_arg};
use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};
use std::rc::Rc;

pub struct Database {
    entries: Vec<(ZStr, ZArray)>,
}

impl Database {
    fn read(vm: &mut Vm, path: &ZStr) -> Option<Self> {
        let bytes = super::streams::open_for_read(vm, path.as_bytes(), "get_browser")?;
        let sections = super::ini::parse(vm, &bytes, true, 1, None)?;
        let mut entries = Vec::new();
        for (name, props) in sections.iter() {
            let (Key::Str(name), Zval::Arr(props)) = (&*name, &*props) else {
                continue;
            };
            let mut values = ZArray::new();
            for (k, v) in props.iter() {
                let Key::Str(k) = &*k else { continue };
                let Zval::Str(s) = &*v else { continue };
                let value = match s.to_ascii_lowercase().as_bytes() {
                    b"on" | b"yes" | b"true" => ZStr::from("1"),
                    b"no" | b"off" | b"none" | b"false" => ZStr::empty(),
                    _ => s.clone(),
                };
                values.set(Key::Str(k.to_ascii_lowercase()), Zval::Str(value));
            }
            entries.push((name.clone(), values));
        }
        Some(Self { entries })
    }
}

// Only '*' and '?' are wildcards in browscap, unlike filesystem globbing.
fn matches(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t, mut star, mut retry) = (0, 0, None, 0);
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == b'?' || pattern[p].eq_ignore_ascii_case(&text[t])) {
            p += 1;
            t += 1;
        } else if pattern.get(p) == Some(&b'*') {
            star = Some(p);
            p += 1;
            retry = t;
        } else if let Some(s) = star {
            retry += 1;
            t = retry;
            p = s + 1;
        } else {
            return false;
        }
    }
    while pattern.get(p) == Some(&b'*') {
        p += 1;
    }
    p == pattern.len()
}

fn pattern_regex(pattern: &[u8]) -> ZStr {
    let mut out = b"~^".to_vec();
    for &c in pattern {
        match c {
            b'?' => out.push(b'.'),
            b'*' => out.extend_from_slice(b".*"),
            b'.' | b'\\' | b'(' | b')' | b'~' | b'+' => {
                out.push(b'\\');
                out.push(c);
            }
            _ => out.push(c.to_ascii_lowercase()),
        }
    }
    out.extend_from_slice(b"$~");
    ZStr::new(out)
}

fn get_browser(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if vm.ext.browscap.is_none() {
        let path = vm
            .ini
            .get(b"browscap".as_slice())
            .cloned()
            .unwrap_or_default();
        if path.is_empty() {
            vm.warn("get_browser(): browscap ini directive not set");
            return Zval::Bool(false);
        }
        let Some(db) = Database::read(vm, &path) else {
            return Zval::Bool(false);
        };
        vm.ext.browscap = Some(Rc::new(db));
    }
    let agent = match arg(args, 0) {
        Zval::Str(s) => s,
        _ => {
            let Some(agent) = vm.request_user_agent.clone() else {
                vm.warn("get_browser(): HTTP_USER_AGENT variable is not set, cannot determine user agent name");
                return Zval::Bool(false);
            };
            agent
        }
    };
    let db = vm.ext.browscap.as_ref().unwrap().clone();
    let mut found = None;
    let mut score = 0;
    for (i, (pattern, _)) in db.entries.iter().enumerate() {
        if pattern.as_bytes().eq_ignore_ascii_case(agent.as_bytes()) {
            found = Some(i);
            break;
        }
        if matches(pattern.as_bytes(), agent.as_bytes()) {
            let n = pattern.iter().filter(|&&c| c != b'*' && c != b'?').count();
            if found.is_none() || n > score {
                found = Some(i);
                score = n;
            }
        }
    }
    let Some(mut index) = found.or_else(|| {
        db.entries
            .iter()
            .position(|(k, _)| k.as_bytes() == b"Default Browser Capability Settings")
    }) else {
        return Zval::Bool(false);
    };
    let mut result = ZArray::new();
    let (pattern, props) = &db.entries[index];
    result.set(
        Key::from_bytes(b"browser_name_regex"),
        Zval::Str(pattern_regex(pattern.as_bytes())),
    );
    result.set(
        Key::from_bytes(b"browser_name_pattern"),
        Zval::Str(pattern.clone()),
    );
    if let Some(parent) = props.get_str(b"parent") {
        result.set(Key::from_bytes(b"parent"), parent.clone());
    }
    let mut seen = std::collections::HashSet::new();
    while seen.insert(index) {
        let props = &db.entries[index].1;
        for (key, value) in props.iter() {
            if *key == Key::from_bytes(b"parent") {
                continue;
            }
            if result.get(&key).is_none() {
                result.set(key.clone(), value.clone());
            }
        }
        let parent_entry = props.get_str(b"parent");
        let Some(Zval::Str(parent)) = parent_entry.as_deref() else {
            break;
        };
        let Some(next) = db.entries.iter().position(|(name, _)| name == parent) else {
            break;
        };
        index = next;
    }
    let result = Zval::arr(result);
    if has_arg(args, 1) && crate::vm::ops::truthy(&arg(args, 1)) {
        result
    } else {
        vm.to_object_cast(&result)
    }
}

pub static FUNCS: &[crate::builtins::signatures::Function] =
    &[php_function!("standard", get_browser(
        php_param!(user_agent: (null|string) = php_default!(null)),
        php_param!(return_array: bool = php_default!(false))
    ) -> (false|array|object))];

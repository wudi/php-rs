use super::{Key, Vm, ZStr, Zval, before_nul, fs};
pub(super) enum Completion {
    Insert(String),
    Common(String),
    List(String),
}

#[derive(Default)]
struct Matches {
    words: Vec<(String, Option<char>)>,
}

impl Matches {
    fn add(&mut self, prefix: &str, name: &[u8], append: Option<char>, fold: bool) {
        let Some(head) = name.get(..prefix.len()) else {
            return;
        };
        if (head == prefix.as_bytes() || (fold && head.eq_ignore_ascii_case(prefix.as_bytes())))
            && let Ok(word) = std::str::from_utf8(&name[prefix.len()..])
        {
            self.words.push((word.to_owned(), append));
        }
    }

    fn shell(&mut self, vm: &mut Vm, text: &str) {
        if let Some(prefix) = text.strip_prefix('$') {
            for key in vm.frame_symbols(0).keys() {
                if let Key::Str(k) = &*key {
                    self.add(prefix, k.as_bytes(), None, false);
                }
            }
        } else if let Some(prefix) = text.strip_prefix('#') {
            for k in vm.ini.keys() {
                self.add(prefix, k.as_bytes(), Some('='), false);
            }
        } else if let Some((class, prefix)) = text.split_once("::") {
            if let Some(ce) = vm.find_class_noload(class.as_bytes()) {
                for method in ce.methods.values() {
                    self.add(prefix, method.name.as_bytes(), Some('('), true);
                }
                for name in ce.consts.keys() {
                    self.add(prefix, name.as_bytes(), None, false);
                }
            }
        } else {
            for name in vm.builtin_fns.keys() {
                self.add(text, name, Some('('), true);
            }
            for name in &vm.user_function_order {
                self.add(text, name.as_bytes(), Some('('), true);
            }
            for name in vm.builtin_constants.order.iter().chain(&vm.constant_order) {
                self.add(text, name.as_bytes(), None, false);
            }
            for name in crate::builtins::class_registry::CLASSES {
                if vm.extension_registry().symbol_available(name.as_bytes()) {
                    self.add(text, name.as_bytes(), None, true);
                }
            }
            for name in &vm.class_order {
                self.add(text, name.as_bytes(), None, true);
            }
        }
    }

    fn files(&mut self, vm: &mut Vm, text: &str) {
        let (dir, prefix) = text.rsplit_once('/').map_or((".", text), |(dir, p)| {
            (if dir.is_empty() { "/" } else { dir }, p)
        });
        let path = fs::abs_path(vm, dir.as_bytes());
        if fs::check_open_basedir_ex(vm, &path, false) {
            return;
        }
        let Ok(entries) = std::fs::read_dir(fs::os_path(&path)) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !prefix.starts_with('.') && name.as_encoded_bytes().starts_with(b".") {
                continue;
            }
            self.add(
                prefix,
                name.as_encoded_bytes(),
                Some(if entry.path().is_dir() { '/' } else { ' ' }),
                false,
            );
        }
    }
}

pub(super) fn complete(vm: &mut Vm, line: &str, end: usize, repeated: bool) -> Option<Completion> {
    let start = line[..end]
        .rfind([
            ' ', '\t', '\n', '"', '\'', '`', '@', '>', '<', '=', ';', '|', '&', '(', '{',
        ])
        .map_or(0, |i| i + 1);
    let text = &line[start..end];
    let state = &mut vm.ext.readline;
    state.line = line.as_bytes().to_vec();
    state.point = end as i32;
    state.end = line.len() as i32;
    let mut matches = Matches::default();
    if let Some(cb) = state.completion.clone() {
        let args = vec![
            Zval::Str(ZStr::from_slice(text.as_bytes())),
            Zval::Long(start as i64),
            Zval::Long(end as i64),
        ];
        let result = vm.call_value(&cb, args)?;
        if let Zval::Arr(array) = result.deref() {
            let gnu = &vm.ext.readline.gnu;
            let append = if super::GNU {
                (!gnu.suppress_append && gnu.append_character() != 0)
                    .then(|| char::from(gnu.append_character()))
            } else {
                Some(' ')
            };
            // PHP supplies a single empty completion for an empty array.
            if array.is_empty() {
                return Some(Completion::Insert(append.into_iter().collect()));
            }
            for value in array.values() {
                if let Some(word) = vm.to_zstr(&value.deref()) {
                    matches.add(text, before_nul(word.as_bytes()), append, false);
                }
            }
        }
    } else if state.shell {
        matches.shell(vm, text);
    } else if state.over == 0 {
        matches.files(vm, text);
    }
    if repeated && matches.words.len() > 1 {
        let mut names: Vec<_> = matches
            .words
            .into_iter()
            .map(|(suffix, _)| format!("{text}{suffix}"))
            .collect();
        names.sort();
        return Some(Completion::List(names.join(" ")));
    }
    let (mut suffix, append) = matches.words.pop()?;
    if matches.words.is_empty() {
        if let Some(c) = append {
            suffix.push(c);
        }
        return Some(Completion::Insert(suffix));
    }
    for (other, _) in matches.words {
        let shared = suffix
            .chars()
            .zip(other.chars())
            .take_while(|(a, b)| a == b)
            .map(|(c, _)| c.len_utf8())
            .sum();
        suffix.truncate(shared);
    }
    Some(Completion::Common(suffix))
}

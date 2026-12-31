//! Request-local line coverage using the PCOV API.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::Path;
use std::rc::Rc;

use indexmap::{IndexMap, IndexSet};

use super::{CallArgs, arg, coverage, errfuncs, fs, pcre};
use crate::array::{Key, ZArray};
use crate::compile::CompiledFile;
use crate::extension::{
    ConstantDefinition, ConstantValue, Dependency, DependencyKind, ExtensionDefinition,
    FunctionDefinition, IniAccess, IniDefinition,
};
use crate::opcode::Op;
use crate::platform::OsStrExt;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

const ALL: i64 = 0;
const INCLUSIVE: i64 = 1;
const EXCLUSIVE: i64 = 2;

pub(super) const DEFINITION: ExtensionDefinition = ExtensionDefinition::new("pcov")
    .with_info(|vm, m| phpinfo_rows(vm, m.version()).into())
    .with_version(|| "1.0.13-dev")
    .with_dependencies(&[Dependency {
        name: "pcre",
        kind: DependencyKind::Required,
    }])
    .with_functions(FUNCTIONS)
    .with_constants(&[
        ConstantDefinition {
            name: "pcov\\all",
            value: ConstantValue::Integer(ALL),
        },
        ConstantDefinition {
            name: "pcov\\inclusive",
            value: ConstantValue::Integer(INCLUSIVE),
        },
        ConstantDefinition {
            name: "pcov\\exclusive",
            value: ConstantValue::Integer(EXCLUSIVE),
        },
    ])
    .with_ini(&[
        IniDefinition {
            name: "pcov.enabled",
            default: Some(b"1"),
            access: IniAccess::SYSTEM,
            on_modify: None,
        },
        ini("pcov.directory", b""),
        ini("pcov.exclude", b""),
        ini("pcov.initial.memory", b"65336"),
        ini("pcov.initial.files", b"64"),
    ])
    .with_request_hooks(Some(request_start), Some(request_shutdown));

const fn ini(name: &'static str, default: &'static [u8]) -> IniDefinition {
    IniDefinition {
        name,
        default: Some(default),
        access: IniAccess::SYSTEM.union(IniAccess::PER_DIRECTORY),
        on_modify: None,
    }
}

const FUNCTIONS: &[FunctionDefinition] = &[
    function("pcov\\start", "namespace pcov; function start() {}", start),
    function("pcov\\stop", "namespace pcov; function stop() {}", stop),
    function(
        "pcov\\collect",
        r"namespace pcov; function collect(int $type = \pcov\all, array $filter = []) {}",
        collect,
    ),
    function(
        "pcov\\clear",
        "namespace pcov; function clear(bool $files = false) {}",
        clear,
    ),
    function(
        "pcov\\waiting",
        "namespace pcov; function waiting() {}",
        waiting,
    ),
    function(
        "pcov\\memory",
        "namespace pcov; function memory() {}",
        memory,
    ),
    function(
        "pcov\\enabled",
        "namespace pcov; function enabled() {}",
        enabled,
    ),
];

const fn function(
    name: &'static str,
    declaration: &'static str,
    handler: crate::func::BuiltinFn,
) -> FunctionDefinition {
    FunctionDefinition {
        name,
        declaration,
        handler,
    }
}

pub(crate) struct State {
    running: bool,
    directory: Vec<u8>,
    exclude: Option<Rc<pcre::Pce>>,
    selected: IndexSet<ZStr>,
    files: IndexMap<usize, IndexSet<u32>>,
    ignored: HashSet<ZStr>,
    waiting: IndexSet<usize>,
    hits: HashSet<(usize, u32)>,
    last_collection: usize,
}

fn api_enabled(vm: &Vm) -> bool {
    let env = {
        let _guard = errfuncs::env_lock();
        std::env::var_os("PCOV_ENABLED")
    };
    match env {
        Some(value) => {
            let value = value.as_encoded_bytes();
            matches!(value, b"1" | b"y")
                || value.eq_ignore_ascii_case(b"yes")
                || value.eq_ignore_ascii_case(b"on")
        }
        None => vm
            .ini
            .get(b"pcov.enabled".as_slice())
            .is_some_and(|value| errfuncs::ini_parse_bool(value)),
    }
}

pub(super) fn phpinfo_rows(vm: &Vm, version: &str) -> [(&'static str, String); 6] {
    let value = |name: &[u8]| vm.ini.get(name).filter(|value| !value.is_empty());
    let directory = value(b"pcov.directory").map_or_else(
        || {
            vm.ext.pcov.as_ref().map_or_else(
                || "auto".into(),
                |state| String::from_utf8_lossy(&state.directory).into_owned(),
            )
        },
        ZStr::to_string_lossy,
    );
    let exclude = value(b"pcov.exclude").map_or_else(|| "none".into(), ZStr::to_string_lossy);
    [
        (
            "PCOV support",
            if api_enabled(vm) {
                "Enabled"
            } else {
                "Disabled"
            }
            .into(),
        ),
        ("PCOV version", version.into()),
        ("pcov.directory", directory),
        ("pcov.exclude", exclude),
        (
            "pcov.initial.memory",
            format!("{} bytes", ini_capacity(vm, b"pcov.initial.memory", 65_336)),
        ),
        (
            "pcov.initial.files",
            ini_capacity(vm, b"pcov.initial.files", 64).to_string(),
        ),
    ]
}

fn request_start(vm: &mut Vm) {
    if !api_enabled(vm) {
        return;
    }
    let configured = vm
        .ini
        .get(b"pcov.directory".as_slice())
        .map_or(b"".as_slice(), ZStr::as_bytes);
    let canonical =
        |dir| std::fs::canonicalize(Path::new(OsStr::from_bytes(&fs::abs_path(vm, dir)))).ok();
    let directory = if configured.is_empty() {
        [b"src".as_slice(), b"lib", b"app", b"."]
            .into_iter()
            .find_map(canonical)
            .map_or_else(Vec::new, |path| path.as_os_str().as_bytes().to_vec())
    } else {
        canonical(configured).map_or_else(
            || configured.to_vec(),
            |path| path.as_os_str().as_bytes().to_vec(),
        )
    };
    let exclude = vm
        .ini
        .get(b"pcov.exclude".as_slice())
        .filter(|value| !value.is_empty())
        .cloned();
    let exclude = exclude.and_then(|pattern| pcre::get_compiled(vm, &pattern));
    let initial_files = ini_capacity(vm, b"pcov.initial.files", 64);
    let initial_memory = ini_capacity(vm, b"pcov.initial.memory", 65_336);
    let mut files = IndexMap::new();
    let _ = files.try_reserve(initial_files);
    let mut selected = IndexSet::new();
    let _ = selected.try_reserve(initial_files);
    let mut hits = HashSet::new();
    let _ = hits.try_reserve(initial_memory / size_of::<(usize, u32)>());
    vm.ext.pcov = Some(Box::new(State {
        running: false,
        directory,
        exclude,
        selected,
        files,
        ignored: HashSet::new(),
        waiting: IndexSet::new(),
        hits,
        last_collection: 0,
    }));
}

fn ini_capacity(vm: &Vm, name: &[u8], default: usize) -> usize {
    vm.ini
        .get(name)
        .and_then(|value| usize::try_from(errfuncs::ini_atoi(value)).ok())
        .unwrap_or(default)
}

fn request_shutdown(vm: &mut Vm) {
    vm.ext.pcov = None;
}

pub(crate) fn remember_file(vm: &mut Vm, compiled: &CompiledFile) {
    let Some(state) = vm.ext.pcov.as_ref() else {
        return;
    };
    let filename = &compiled.main.filename;
    let previously_selected = state.selected.get_index_of(filename);
    if previously_selected.is_some_and(|id| state.files.contains_key(&id))
        || !filename.starts_with(&state.directory)
        || state.ignored.contains(filename)
    {
        return;
    }
    let exclude = state.exclude.clone();
    if previously_selected.is_none()
        && let Some(pattern) = exclude
        && pcre::regex_is_match(vm, &pattern, filename)
    {
        if let Some(state) = vm.ext.pcov.as_mut() {
            state.ignored.insert(filename.clone());
        }
        return;
    }
    let Some(state) = vm.ext.pcov.as_mut() else {
        return;
    };
    let lines = coverage::executable_lines(compiled);
    let (id, _) = state.selected.insert_full(filename.clone());
    state.files.insert(id, lines);
}

impl State {
    pub(crate) fn record(&mut self, filename: &ZStr, op: &Op) {
        if self.running
            && coverage::is_executable(op)
            && let Some(id) = self.selected.get_index_of(filename)
            && self.hits.insert((id, op.line))
        {
            self.waiting.insert(id);
        }
    }
}

fn enabled(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(api_enabled(vm))
}

fn start(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    if let Some(state) = vm.ext.pcov.as_mut() {
        state.running = true;
    }
    Zval::Null
}

fn stop(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    if let Some(state) = vm.ext.pcov.as_mut() {
        state.running = false;
    }
    Zval::Null
}

fn waiting(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(state) = vm.ext.pcov.as_ref() else {
        return Zval::Null;
    };
    Zval::arr(ZArray::from_list(
        state
            .waiting
            .iter()
            .map(|&id| Zval::Str(state.selected[id].clone()))
            .collect(),
    ))
}

fn clear(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if let Some(state) = vm.ext.pcov.as_mut() {
        state.hits.clear();
        state.waiting.clear();
        state.last_collection = 0;
        if matches!(arg(args, 0), Zval::Bool(true)) {
            state.files.clear();
        }
    }
    Zval::Null
}

fn memory(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let Some(state) = vm.ext.pcov.as_ref() else {
        return Zval::Null;
    };
    let unused = state.hits.capacity() - state.hits.len();
    Zval::Long((unused * size_of::<(usize, u32)>()) as i64)
}

fn collect(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(state) = vm.ext.pcov.as_mut() else {
        return Zval::Null;
    };
    let kind = match arg(args, 0) {
        Zval::Long(kind) => kind,
        _ => ALL,
    };
    if !matches!(kind, ALL | INCLUSIVE | EXCLUSIVE) {
        vm.type_error(r"type must be \pcov\inclusive, \pcov\exclusive, or \pcov\all");
        return Zval::Null;
    }
    let mut out = ZArray::new();
    if state.last_collection == state.hits.len() {
        return Zval::arr(out);
    }
    state.last_collection = state.hits.len();
    let mut names = IndexSet::new();
    if kind != ALL
        && let Zval::Arr(filter) = arg(args, 1)
    {
        names.extend(filter.iter().filter_map(|(_, value)| match &*value {
            Zval::Str(name) => Some(name.clone()),
            _ => None,
        }));
    }
    let add = |out: &mut ZArray, id: usize, executable: &IndexSet<u32>| {
        let mut lines = ZArray::with_capacity(executable.len());
        for &line in executable {
            let value = if state.hits.contains(&(id, line)) {
                1
            } else {
                -1
            };
            lines.set(Key::Int(i64::from(line)), Zval::Long(value));
        }
        out.set(Key::Str(state.selected[id].clone()), Zval::arr(lines));
    };
    if kind == INCLUSIVE {
        for name in &names {
            if let Some(id) = state.selected.get_index_of(name)
                && let Some(lines) = state.files.get(&id)
            {
                add(&mut out, id, lines);
            }
        }
    } else {
        for (&id, lines) in &state.files {
            if !names.contains(&state.selected[id]) {
                add(&mut out, id, lines);
            }
        }
    }
    Zval::arr(out)
}

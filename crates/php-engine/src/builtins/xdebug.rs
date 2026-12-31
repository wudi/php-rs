//! Xdebug-compatible line coverage and SAPI header observation.

use std::collections::HashSet;

use indexmap::{IndexMap, IndexSet};

use super::{CallArgs, arg, coverage, errfuncs, has_arg};
use crate::array::{Key, ZArray};
use crate::compile::CompiledFile;
use crate::extension::{
    ConstantDefinition, ConstantValue, ExtensionDefinition, FunctionDefinition, IniAccess,
    IniDefinition,
};
use crate::opcode::Op;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

const UNUSED: i64 = 1;
const DEAD_CODE: i64 = 2;
const BRANCH_CHECK: i64 = 4;
const FILTER_CODE_COVERAGE: i64 = 0x100;
const FILTER_NONE: i64 = 0;
const PATH_INCLUDE: i64 = 1;
const PATH_EXCLUDE: i64 = 2;

pub(super) const DEFINITION: ExtensionDefinition = ExtensionDefinition::new("xdebug")
    .with_info(|vm, m| {
        crate::builtins::ext_kit::info_rows(&[
            ("Version", m.version()),
            (
                "Code Coverage",
                if coverage_active(vm) {
                    "enabled"
                } else {
                    "disabled"
                },
            ),
        ])
    })
    .with_version(|| "3.5.3")
    .with_zend_extension()
    .with_functions(FUNCTIONS)
    .with_constants(&[
        constant("XDEBUG_CC_UNUSED", UNUSED),
        constant("XDEBUG_CC_DEAD_CODE", DEAD_CODE),
        constant("XDEBUG_CC_BRANCH_CHECK", BRANCH_CHECK),
        constant("XDEBUG_FILTER_CODE_COVERAGE", FILTER_CODE_COVERAGE),
        constant("XDEBUG_FILTER_NONE", FILTER_NONE),
        constant("XDEBUG_PATH_INCLUDE", PATH_INCLUDE),
        constant("XDEBUG_PATH_EXCLUDE", PATH_EXCLUDE),
    ])
    .with_ini(&[
        ini("xdebug.mode", b"off", IniAccess::SYSTEM),
        ini(
            "xdebug.start_with_request",
            b"default",
            IniAccess::SYSTEM.union(IniAccess::PER_DIRECTORY),
        ),
        ini("xdebug.show_exception_trace", b"0", IniAccess::ALL),
        ini("xdebug.scream", b"0", IniAccess::ALL),
    ])
    .with_request_hooks(Some(request_start), Some(request_shutdown));

const fn constant(name: &'static str, value: i64) -> ConstantDefinition {
    ConstantDefinition {
        name,
        value: ConstantValue::Integer(value),
    }
}

const fn ini(name: &'static str, default: &'static [u8], access: IniAccess) -> IniDefinition {
    IniDefinition {
        name,
        default: Some(default),
        access,
        on_modify: None,
    }
}

const FUNCTIONS: &[FunctionDefinition] = &[
    FunctionDefinition {
        name: "xdebug_info",
        declaration: "function xdebug_info(?string $category = null) {}",
        handler: info,
    },
    FunctionDefinition {
        name: "xdebug_get_headers",
        declaration: "function xdebug_get_headers() {}",
        handler: get_headers,
    },
    FunctionDefinition {
        name: "xdebug_is_debugger_active",
        declaration: "function xdebug_is_debugger_active(): bool {}",
        handler: debugger_active,
    },
    FunctionDefinition {
        name: "xdebug_set_filter",
        declaration: "function xdebug_set_filter(int $group, int $type, array $filters) {}",
        handler: set_filter,
    },
    FunctionDefinition {
        name: "xdebug_start_code_coverage",
        declaration: "function xdebug_start_code_coverage(int $options = 0) {}",
        handler: start,
    },
    FunctionDefinition {
        name: "xdebug_stop_code_coverage",
        declaration: "function xdebug_stop_code_coverage(bool $cleanup = true) {}",
        handler: stop,
    },
    FunctionDefinition {
        name: "xdebug_code_coverage_started",
        declaration: "function xdebug_code_coverage_started() {}",
        handler: started,
    },
    FunctionDefinition {
        name: "xdebug_get_code_coverage",
        declaration: "function xdebug_get_code_coverage() {}",
        handler: get_coverage,
    },
];

pub(crate) struct State {
    pub(crate) coverage: Coverage,
    pub(crate) headers: Vec<Vec<u8>>,
}

#[derive(Default)]
pub(crate) struct Coverage {
    running: bool,
    report_unused: bool,
    filter: PathFilter,
    files: IndexMap<ZStr, FileLines>,
}

#[derive(Default)]
enum PathFilter {
    #[default]
    All,
    Include(Vec<ZStr>),
    Exclude(Vec<ZStr>),
}

impl PathFilter {
    fn includes(&self, filename: &[u8]) -> bool {
        let any_prefix = |paths: &[ZStr]| {
            paths.iter().any(|path| {
                filename
                    .get(..path.len())
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(path))
            })
        };
        match self {
            Self::All => true,
            Self::Include(paths) => any_prefix(paths),
            Self::Exclude(paths) => !any_prefix(paths),
        }
    }
}

struct FileLines {
    executable: IndexSet<u32>,
    hits: HashSet<u32>,
}

impl Coverage {
    pub(crate) fn remember_file(&mut self, compiled: &CompiledFile) {
        let filename = &compiled.main.filename;
        if self.filter.includes(filename) && !self.files.contains_key(filename) {
            let mut executable = coverage::executable_lines(compiled);
            executable.sort_unstable();
            self.files.insert(
                filename.clone(),
                FileLines {
                    executable,
                    hits: HashSet::new(),
                },
            );
        }
    }

    pub(crate) fn record(&mut self, filename: &ZStr, op: &Op) {
        if self.running
            && coverage::is_executable(op)
            && let Some(file) = self.files.get_mut(filename)
        {
            file.hits.insert(op.line);
        }
    }
}

fn request_start(vm: &mut Vm) {
    let env = {
        let _guard = errfuncs::env_lock();
        std::env::var_os("XDEBUG_MODE").filter(|mode| !mode.is_empty())
    };
    let mode = env.as_ref().map_or_else(
        || {
            vm.ini
                .get(b"xdebug.mode".as_slice())
                .map_or(b"".as_slice(), ZStr::as_bytes)
        },
        |value| value.as_encoded_bytes(),
    );
    let mut modes = mode.split(|&byte| byte == b',').map(<[u8]>::trim_ascii);
    if modes.any(|mode| mode == b"coverage") {
        vm.ext.xdebug = Some(Box::new(State {
            coverage: Coverage::default(),
            headers: Vec::new(),
        }));
    }
}

fn request_shutdown(vm: &mut Vm) {
    vm.ext.xdebug = None;
}

pub(super) fn coverage_active(vm: &Vm) -> bool {
    vm.ext.xdebug.is_some()
}

fn info(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    match arg(args, 0) {
        Zval::Str(group) if group.as_bytes() == b"mode" => {
            let mut modes = ZArray::new();
            if coverage_active(vm) {
                modes.push(Zval::from("coverage"));
            }
            Zval::arr(modes)
        }
        Zval::Str(group) if group.as_bytes() == b"extension-flags" => Zval::arr(ZArray::new()),
        Zval::Str(group) => {
            vm.warn(format!(
                "The information group '{}' is not available",
                group.to_string_lossy()
            ));
            Zval::Null
        }
        _ => {
            super::phpinfo::print_custom_extension(vm, b"xdebug");
            Zval::Null
        }
    }
}

fn debugger_active(_: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(false)
}

fn get_headers(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let list = vm.ext.xdebug.as_ref().map_or_else(Vec::new, |state| {
        state
            .headers
            .iter()
            .map(|header| Zval::Str(ZStr::from_slice(header)))
            .collect()
    });
    Zval::arr(ZArray::from_list(list))
}

fn set_filter(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(state) = vm.ext.xdebug.as_mut() else {
        return Zval::Null;
    };
    let Zval::Long(FILTER_CODE_COVERAGE) = arg(args, 0) else {
        vm.value_error("Only the code coverage filter group is supported");
        return Zval::Null;
    };
    let Zval::Arr(items) = arg(args, 2) else {
        return Zval::Null;
    };
    let paths = items.iter().filter_map(|(_, value)| match &*value {
        Zval::Str(value) => Some(value.clone()),
        _ => None,
    });
    state.coverage.filter = match arg(args, 1) {
        Zval::Long(FILTER_NONE) => PathFilter::All,
        Zval::Long(PATH_INCLUDE) => PathFilter::Include(paths.collect()),
        Zval::Long(PATH_EXCLUDE) => PathFilter::Exclude(paths.collect()),
        _ => {
            vm.warn("The code coverage filter supports XDEBUG_PATH_INCLUDE, XDEBUG_PATH_EXCLUDE, and XDEBUG_FILTER_NONE");
            return Zval::Null;
        }
    };
    Zval::Null
}

fn start(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(state) = vm.ext.xdebug.as_mut() else {
        vm.warn(
            "Code coverage needs to be enabled in php.ini by setting 'xdebug.mode' to 'coverage'",
        );
        return Zval::Bool(false);
    };
    let flags = match arg(args, 0) {
        Zval::Long(flags) => flags,
        _ => 0,
    };
    if flags & (BRANCH_CHECK | DEAD_CODE) != 0 {
        vm.warn("This php-rs build supports Xdebug line coverage only");
        return Zval::Bool(false);
    }
    state.coverage.running = true;
    state.coverage.report_unused = flags & UNUSED != 0;
    Zval::Bool(true)
}

fn stop(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(state) = vm.ext.xdebug.as_mut() else {
        return Zval::Bool(false);
    };
    let coverage = &mut state.coverage;
    if !std::mem::take(&mut coverage.running) {
        return Zval::Bool(false);
    }
    if !has_arg(args, 0) || matches!(arg(args, 0), Zval::Bool(true)) {
        for file in coverage.files.values_mut() {
            file.hits.clear();
        }
        coverage.report_unused = false;
    }
    Zval::Bool(true)
}

fn started(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    Zval::Bool(
        vm.ext
            .xdebug
            .as_ref()
            .is_some_and(|state| state.coverage.running),
    )
}

fn get_coverage(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let mut result = ZArray::new();
    if let Some(state) = vm.ext.xdebug.as_ref() {
        for (filename, file) in &state.coverage.files {
            let mut lines = ZArray::new();
            for &line in &file.executable {
                let hit = file.hits.contains(&line);
                if hit || state.coverage.report_unused {
                    lines.set(Key::Int(line.into()), Zval::Long(if hit { 1 } else { -1 }));
                }
            }
            if !lines.is_empty() {
                result.set(Key::Str(filename.clone()), Zval::arr(lines));
            }
        }
    }
    Zval::arr(result)
}

//! Workspace index: a compact projection of every known file, plus name-keyed
//! lookup maps. Open documents are inserted as they are analysed; closed files
//! are parsed by background workers in the running server.

use std::borrow::Borrow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{BuildHasher, RandomState};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, OnceLock, Weak};
use std::time::{Duration, SystemTime};

use hashbrown::HashTable;
use hashbrown::hash_table::OccupiedEntry;
use lsp_types::{Position, Range};
use php_ast::Span;
use smallvec::SmallVec;

use super::positions::RangeIndex;
use super::types::{self, TypeRef};
use super::{
    AnonymousConstructor, CallSite, CallTarget, Decl, DeclKind, DocumentedMembers,
    DocumentedMethod, DocumentedProperty, FileAnalysis, Heritage, HeritageKind, IndexedRecords,
    MemberKind, MemberRef, NameRef, NsContext, Receiver, RefKind, VersionDiagnostic,
};
use crate::config::Config;
use crate::document::LineIndex;

pub(crate) mod disk_cache;

/// Whether `path` lives under a `vendor` directory (dependency tier).
pub fn is_vendor(path: &Path) -> bool {
    path.components()
        .any(|component| component.as_os_str() == "vendor")
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct FileIndex {
    pub path: PathBuf,
    pub vendor: bool,
    pub len: u64,
    pub modified: Option<SystemTime>,
    pub(crate) complete_syntax: bool,
    records: Arc<IndexedRecords>,
    workspace_symbols: Box<[u32]>,
    declaration_ranges: DeclarationRanges,
    pub(crate) alias_ranges: Box<[(Span, Range)]>,
    pub(crate) syntax_diagnostics: Box<[(Range, String)]>,
    pub(crate) version_diagnostics: Box<[VersionDiagnostic]>,
    pub(crate) variable_diagnostics: IndexedVariableDiagnostics,
    pub(crate) reference_ranges: ReferenceRanges,
    #[serde(skip)]
    cursor: OnceLock<Box<IndexedCursor>>,
    calls: Box<[CallRecord]>,
    call_details: Option<Box<CallDetails>>,
    named_calls: Box<[NamedCall]>,
}

struct IndexedCursor {
    decls: RangeIndex,
    names: RangeIndex,
    members: RangeIndex,
}

impl std::ops::Deref for FileIndex {
    type Target = IndexedRecords;

    fn deref(&self) -> &Self::Target {
        &self.records
    }
}

impl FileIndex {
    pub(crate) fn records_identity(&self) -> Weak<IndexedRecords> {
        Arc::downgrade(&self.records)
    }

    pub(crate) fn has_records(&self, identity: &Weak<IndexedRecords>) -> bool {
        std::ptr::eq(Arc::as_ptr(&self.records), identity.as_ptr())
    }

    pub fn new(
        path: PathBuf,
        vendor: bool,
        len: u64,
        modified: Option<SystemTime>,
        analysis: impl Borrow<FileAnalysis>,
    ) -> Self {
        let records = Arc::clone(&analysis.borrow().records);
        let workspace_symbols = records
            .decls
            .iter()
            .enumerate()
            .filter_map(|(index, decl)| {
                (!decl.kind.is_member() && !super::is_anonymous_class(&decl.fqn))
                    .then_some(index as u32)
            })
            .collect();
        Self {
            path,
            vendor,
            len,
            modified,
            complete_syntax: analysis.borrow().parse_error.is_none(),
            records,
            workspace_symbols,
            declaration_ranges: DeclarationRanges::default(),
            alias_ranges: Box::default(),
            syntax_diagnostics: Box::default(),
            version_diagnostics: Box::default(),
            variable_diagnostics: IndexedVariableDiagnostics::Unavailable,
            reference_ranges: ReferenceRanges::default(),
            cursor: OnceLock::new(),
            calls: Box::default(),
            call_details: None,
            named_calls: Box::default(),
        }
    }

    pub(crate) fn declaration_at(&self, position: Position) -> Option<usize> {
        let len = self.declaration_ranges.rows.len();
        let range = |index| self.decl_range(index).expect("indexed declaration range");
        match self.cursor() {
            Some(cursor) => cursor.decls.containing(len, position, range),
            None => (0..len).find(|&index| {
                let r = range(index);
                r.start <= position && position < r.end
            }),
        }
    }

    pub(crate) fn decl_range(&self, ordinal: usize) -> Option<Range> {
        self.declaration_ranges.selection(ordinal)
    }

    pub(crate) fn body_range(&self, ordinal: usize) -> Option<Range> {
        self.declaration_ranges.body(ordinal)
    }

    pub(crate) fn reference_at(&self, position: Position, member: bool) -> Option<usize> {
        let (base, len) = self.reference_range_group(member);
        let range = |index| {
            self.reference_ranges
                .get(base + index)
                .expect("indexed range")
        };
        match self.cursor() {
            Some(cursor) => {
                let group = if member {
                    &cursor.members
                } else {
                    &cursor.names
                };
                group.containing(len, position, range)
            }
            None => (0..len).find(|&index| {
                let r = range(index);
                r.start <= position && position < r.end
            }),
        }
    }

    fn reference_range_group(&self, member: bool) -> (usize, usize) {
        let len = self.reference_ranges.compact.len();
        let names = self.name_refs.len().min(len);
        if member {
            (names, len - names)
        } else {
            (0, names)
        }
    }

    fn cursor(&self) -> Option<&IndexedCursor> {
        let (name_base, names) = self.reference_range_group(false);
        let (member_base, members) = self.reference_range_group(true);
        if self.declaration_ranges.rows.len().max(names).max(members) < RangeIndex::MIN_SIZE {
            return None;
        }
        Some(
            self.cursor
                .get_or_init(|| {
                    Box::new(IndexedCursor {
                        decls: RangeIndex::new(self.declaration_ranges.rows.len(), |index| {
                            self.decl_range(index).expect("indexed declaration range")
                        }),
                        names: RangeIndex::new(names, |index| {
                            self.reference_ranges
                                .get(name_base + index)
                                .expect("name range")
                        }),
                        members: RangeIndex::new(members, |index| {
                            self.reference_ranges
                                .get(member_base + index)
                                .expect("member range")
                        }),
                    })
                })
                .as_ref(),
        )
    }

    pub(crate) fn workspace_symbols(&self) -> impl Iterator<Item = (usize, &Decl)> {
        self.workspace_symbols.iter().map(|&index| {
            let index = index as usize;
            (index, &self.decls[index])
        })
    }

    pub(crate) fn calls_in(&self, owner: usize) -> impl Iterator<Item = IndexedCall<'_>> {
        let start = self
            .calls
            .partition_point(|call| (call.enclosing as usize) < owner);
        self.calls[start..]
            .iter()
            .take_while(move |call| call.enclosing as usize == owner)
            .map(|call| call.resolve(self))
    }

    pub(crate) fn matches_disk(&self) -> bool {
        self.modified.is_some()
            && std::fs::metadata(&self.path)
                .is_ok_and(|metadata| !self.is_stale(metadata.len(), metadata.modified().ok()))
    }

    pub(crate) fn is_current(&self) -> bool {
        self.modified.is_none() || self.matches_disk()
    }

    pub fn is_stale(&self, len: u64, modified: Option<SystemTime>) -> bool {
        self.len != len || self.modified != modified
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) enum IndexedVariableDiagnostics {
    Unavailable,
    Empty,
    Ready(Box<VariableDiagnostics>),
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct VariableDiagnostics {
    pub(crate) reads: Box<[IndexedVariableRead]>,
    pub(crate) calls: Box<[IndexedVariableCall]>,
    pub(crate) unbound_this: Box<[Range]>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct IndexedVariableRead {
    pub(crate) name: String,
    pub(crate) sites: super::resolve::VariableReadSites,
    pub(crate) range: Range,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct IndexedVariableCall {
    pub(crate) call: CallSite,
    /// Argument ordinal and the scope that owns the variable binding.
    pub(crate) outputs: Box<[(usize, usize)]>,
}

impl IndexedVariableDiagnostics {
    fn collect(analysis: &FileAnalysis, source_len: usize, range: impl Fn(Span) -> Range) -> Self {
        let unbound = super::resolve::UnboundVariableReads::new(analysis, source_len);
        let unbound_this: Box<[_]> = analysis
            .vars
            .iter()
            .filter(|occurrence| occurrence.unbound_this)
            .map(|occurrence| range(occurrence.span))
            .collect();
        if unbound.reads.is_empty() && unbound_this.is_empty() {
            return Self::Empty;
        }
        let calls = analysis
            .calls
            .iter()
            .filter(|_| !unbound.reads.is_empty())
            .filter_map(|call| {
                let outputs: Box<[_]> = unbound
                    .possible_outputs(call)
                    .map(|(index, _, scope)| (index, scope))
                    .collect();
                (!outputs.is_empty()).then(|| IndexedVariableCall {
                    call: call.clone(),
                    outputs,
                })
            })
            .collect();
        let reads = unbound
            .reads
            .into_iter()
            .map(|read| IndexedVariableRead {
                name: read.occurrence.name.clone(),
                sites: read.sites,
                range: range(read.occurrence.span),
            })
            .collect();
        Self::Ready(Box::new(VariableDiagnostics {
            reads,
            calls,
            unbound_this,
        }))
    }
}

/// A short UTF-16 range, or an index into a side table of full ranges.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy)]
struct PackedRange([u16; 3]);

impl PackedRange {
    const WIDE: u16 = u16::MAX;
    const MISSING: Self = Self([Self::WIDE, u16::MAX, u16::MAX]);

    fn full(range: Range, wide: &mut Vec<Range>) -> Self {
        let index = u32::try_from(wide.len()).expect("too many ranges");
        assert_ne!(index, u32::MAX, "too many ranges");
        wide.push(range);
        Self([Self::WIDE, (index >> 16) as u16, index as u16])
    }

    fn absolute(range: Range, wide: &mut Vec<Range>) -> Self {
        if range.start.line == range.end.line
            && range.start.line < u32::from(Self::WIDE)
            && let (Ok(start), Ok(end)) = (
                u16::try_from(range.start.character),
                u16::try_from(range.end.character),
            )
        {
            Self([range.start.line as u16, start, end])
        } else {
            Self::full(range, wide)
        }
    }

    fn relative(range: Range, anchor: u32, wide: &mut Vec<Range>) -> Self {
        let before = anchor.checked_sub(range.start.line);
        let after = range.end.line.checked_sub(anchor);
        if let (Some(before), Some(after), Ok(start), Ok(end)) = (
            before.and_then(|lines| u8::try_from(lines).ok()),
            after.and_then(|lines| u8::try_from(lines).ok()),
            u16::try_from(range.start.character),
            u16::try_from(range.end.character),
        ) && u16::from_be_bytes([before, after]) != Self::WIDE
        {
            Self([u16::from_be_bytes([before, after]), start, end])
        } else {
            Self::full(range, wide)
        }
    }

    fn range(self, wide: &[Range], anchor: Option<u32>) -> Option<Range> {
        let [line, start, end] = self.0;
        if line == Self::WIDE {
            return wide
                .get((usize::from(start) << 16) | usize::from(end))
                .copied();
        }
        let (first, last) = if let Some(anchor) = anchor {
            let [before, after] = line.to_be_bytes();
            (anchor - u32::from(before), anchor + u32::from(after))
        } else {
            (u32::from(line), u32::from(line))
        };
        Some(Range::new(
            Position::new(first, u32::from(start)),
            Position::new(last, u32::from(end)),
        ))
    }
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
pub(crate) struct ReferenceRanges {
    compact: Box<[PackedRange]>,
    wide: Box<[Range]>,
}

impl ReferenceRanges {
    fn new(ranges: impl Iterator<Item = Range>) -> Self {
        let mut wide = Vec::new();
        let compact = ranges
            .map(|range| PackedRange::absolute(range, &mut wide))
            .collect();
        Self {
            compact,
            wide: wide.into_boxed_slice(),
        }
    }

    pub(crate) fn get(&self, index: usize) -> Option<Range> {
        self.compact.get(index)?.range(&self.wide, None)
    }
}

/// Each row keeps its declaration ordinal. Body lines are relative to the
/// selection start, so common multiline declarations need only six bytes
/// per range without a separate ordinal table.
#[derive(serde::Serialize, serde::Deserialize, Default)]
struct DeclarationRanges {
    rows: Box<[[PackedRange; 2]]>,
    wide: Box<[Range]>,
}

impl DeclarationRanges {
    fn new(ranges: impl Iterator<Item = (Range, Option<Range>)>) -> Self {
        let mut wide = Vec::new();
        let rows = ranges
            .map(|(selection, body)| {
                let name = PackedRange::absolute(selection, &mut wide);
                let body = body.map_or(PackedRange::MISSING, |body| {
                    PackedRange::relative(body, selection.start.line, &mut wide)
                });
                [name, body]
            })
            .collect();
        Self {
            rows,
            wide: wide.into_boxed_slice(),
        }
    }

    fn selection(&self, ordinal: usize) -> Option<Range> {
        self.rows.get(ordinal)?[0].range(&self.wide, None)
    }

    fn body(&self, ordinal: usize) -> Option<Range> {
        let [selection, body] = *self.rows.get(ordinal)?;
        let anchor = selection.range(&self.wide, None)?.start.line;
        body.range(&self.wide, Some(anchor))
    }
}

// Most calls already have a name or member reference with the original span.
#[derive(serde::Serialize, serde::Deserialize)]
struct CallRecord {
    enclosing: u32,
    target: CallRecordTarget,
}

#[derive(serde::Serialize, serde::Deserialize)]
enum CallRecordTarget {
    Function(u32),
    FunctionNamespace(u32),
    Member(u32),
    Detailed(u32),
}

#[derive(serde::Serialize, serde::Deserialize)]
struct CallDetails {
    sites: Box<[CallDetail]>,
    names: Box<[Box<str>]>,
    ranges: ReferenceRanges,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct NamedCall {
    pub(crate) targets: Box<[NamedCallTarget]>,
    pub(crate) labels: Box<[NamedLabel]>,
    pub(crate) unpacks: Box<[super::NamedUnpack]>,
    pub(crate) forwarded_by: Box<[Forwarding]>,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct FactoryRecords {
    /// Start of the returned closure and ordinal of the enclosing function.
    pub(crate) declarations: Box<[(u32, u32)]>,
    /// Ordinals of function references whose result goes straight to an invocation.
    pub(crate) calls: Box<[(u32, FactoryInvocation)]>,
    pub(crate) includes: Box<[PathBuf]>,
    pub(crate) indirect: bool,
}

impl FactoryRecords {
    pub(crate) fn factory(&self, start: u32) -> Option<usize> {
        let entry = self
            .declarations
            .binary_search_by_key(&start, |entry| entry.0)
            .ok()?;
        Some(self.declarations[entry].1 as usize)
    }

    pub(crate) fn invocation(&self, reference: usize) -> Option<&FactoryInvocation> {
        let entry = self
            .calls
            .binary_search_by_key(&reference, |entry| entry.0 as usize)
            .ok()?;
        Some(&self.calls[entry].1)
    }
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct FactoryInvocation {
    pub(crate) labels: Box<[NamedLabel]>,
    pub(crate) opaque_unpack: bool,
    pub(crate) forwarded_by: Box<[Forwarding]>,
}

impl From<&CallSite> for FactoryInvocation {
    fn from(call: &CallSite) -> Self {
        Self {
            labels: call
                .named_labels()
                .map(|(name, span, written, repeated)| NamedLabel {
                    name: name.to_owned(),
                    span,
                    raw: (name != written).then(|| written.into()),
                    repeated,
                    shared: false,
                })
                .collect(),
            opaque_unpack: call.has_uneditable_named_unpack(),
            forwarded_by: Box::default(),
        }
    }
}

/// A function that only passes its sole array parameter to another call.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct ArrayWrapper {
    pub(crate) parameter: Box<str>,
    pub(crate) reference: u32,
    pub(crate) target: ArrayWrapperTarget,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) enum ArrayWrapperTarget {
    Native {
        function: Box<str>,
        forwarding: Forwarding,
    },
    Function {
        argument_name: Option<Box<str>>,
    },
}

impl ArrayWrapper {
    pub(crate) fn binds(&self, name: Option<&str>) -> bool {
        name.is_none_or(|name| name == self.parameter.as_ref())
    }
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) enum ArrayCallInput {
    Literal(ArrayArgument),
    Wrapper(u32),
    /// The written keys and every consumer are in a shared NamedCall.
    Shared(Option<Box<str>>),
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct ArrayArgument {
    pub(crate) name: Option<Box<str>>,
    pub(crate) keys: Option<super::NamedUnpack>,
}

impl ArrayArgument {
    pub(crate) fn binds(&self, wrapper: &ArrayWrapper) -> bool {
        wrapper.binds(self.name.as_deref())
    }

    pub(crate) fn labels(&self) -> &[NamedLabel] {
        match &self.keys {
            Some(super::NamedUnpack::Literal(labels)) => labels,
            _ => &[],
        }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct NamedLabel {
    pub(crate) name: String,
    pub(crate) span: Span,
    /// Another written key of this name in the same unpacked array.
    pub(crate) repeated: bool,
    /// This key supplies every destination of a group of forwarded calls.
    pub(crate) shared: bool,
    /// Source spelling of an escaped string key, inside its quotes.
    pub(crate) raw: Option<Box<str>>,
}

impl NamedLabel {
    pub(crate) fn written(&self) -> &str {
        self.raw.as_deref().unwrap_or(&self.name)
    }
}

impl NamedCall {
    pub(crate) fn forwards_at_runtime(&self, index: &WorkspaceIndex) -> bool {
        self.forwarded_by.iter().all(|hop| hop.is_active(index))
    }

    pub(crate) fn wrapper_parameter(&self) -> Option<u32> {
        match self.unpacks.as_ref() {
            [super::NamedUnpack::WrapperParameter(ordinal)] => Some(*ordinal),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Forwarding {
    pub(crate) builtin: ForwardingBuiltin,
    binding: ForwardingBinding,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
enum ForwardingBinding {
    Named(Box<[String]>),
    Indexed(#[serde(with = "disk_cache::shared_arc")] Arc<types::CallbackResult>),
}

impl Forwarding {
    pub(super) fn named(builtin: ForwardingBuiltin, candidates: Box<[String]>) -> Self {
        Self {
            builtin,
            binding: ForwardingBinding::Named(candidates),
        }
    }

    pub(super) fn indexed(builtin: ForwardingBuiltin, target: &Arc<types::CallbackResult>) -> Self {
        Self {
            builtin,
            binding: ForwardingBinding::Indexed(Arc::clone(target)),
        }
    }

    pub(crate) fn is_active(&self, index: &WorkspaceIndex) -> bool {
        match &self.binding {
            ForwardingBinding::Named(candidates) => {
                types::selected_builtin_function(index, candidates).is_some_and(|function| {
                    ForwardingBuiltin::from_name(function.name) == Some(self.builtin)
                })
            }
            ForwardingBinding::Indexed(target) => {
                resolve_forwarder(index, target) == ForwarderResolution::Builtin(self.builtin)
            }
        }
    }

    pub(crate) fn shadow_changed(&self, index: &WorkspaceIndex) -> bool {
        let ForwardingBinding::Named(candidates) = &self.binding else {
            return false;
        };
        types::selected_function(index, candidates)
            .and_then(|location| index.file_for(&location))
            .is_some_and(|file| !file.is_current())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ForwarderResolution {
    Builtin(ForwardingBuiltin),
    Ordinary,
    Ambiguous,
}

pub(crate) fn resolve_forwarder(
    index: &WorkspaceIndex,
    target: &types::CallbackResult,
) -> ForwarderResolution {
    use ForwarderResolution::{Ambiguous, Builtin, Ordinary};

    let Some(target) = target.resolve_current_call_target(index) else {
        return Ambiguous;
    };
    let mut identity = None;
    target.visit_call_targets(&mut |branch| {
        let candidate = match branch {
            types::CallbackResult::FunctionCallable { candidates, .. } => {
                if let Some(function) = types::selected_builtin_function(index, candidates) {
                    ForwardingBuiltin::from_name(function.name).map_or(Ordinary, Builtin)
                } else if types::selected_function(index, candidates)
                    .and_then(|location| index.file_for(&location))
                    .is_some_and(|file| file.is_current())
                {
                    Ordinary
                } else {
                    Ambiguous
                }
            }
            types::CallbackResult::MethodCallable { name, receiver, .. }
                if name.eq_ignore_ascii_case("__invoke")
                    && receiver.alternatives().iter().any(|part| {
                        types::class_of(part)
                            .is_some_and(|class| class.eq_ignore_ascii_case("Closure"))
                    }) =>
            {
                Ambiguous
            }
            types::CallbackResult::MethodCallable { .. }
            | types::CallbackResult::ClosureCallable { .. } => Ordinary,
            _ => Ambiguous,
        };
        identity = Some(match identity {
            Some(previous) if previous != candidate => Ambiguous,
            _ => candidate,
        });
    });
    identity.unwrap_or(Ambiguous)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum ForwardingBuiltin {
    CallUserFunc,
    CallUserFuncArray,
}

impl ForwardingBuiltin {
    pub(super) const ALL: [Self; 2] = [Self::CallUserFunc, Self::CallUserFuncArray];

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|builtin| name.eq_ignore_ascii_case(builtin.name()))
    }

    fn name(self) -> &'static str {
        match self {
            Self::CallUserFunc => "call_user_func",
            Self::CallUserFuncArray => "call_user_func_array",
        }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct ArrayWrapperCall {
    pub(crate) candidates: Box<[String]>,
    pub(crate) argument_name: Option<Box<str>>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct SharedArraySafety {
    pub(crate) wrappers: Vec<ArrayWrapperCall>,
    pub(crate) native: Vec<Forwarding>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) enum NamedCallTarget {
    Function(Box<[String]>),
    ArrayWrapper(ArrayWrapperCall),
    SharedArraySafety(#[serde(with = "disk_cache::shared_arc")] Arc<SharedArraySafety>),
    Member(u32),
    MethodCallable {
        name: String,
        receiver: Box<TypeRef>,
        #[serde(with = "disk_cache::shared_arc::optional")]
        scope: Option<Arc<str>>,
        method_static: bool,
        late_static: bool,
    },
    Constructor(String),
    AnonymousConstructor(Box<AnonymousConstructor>),
    Closure(#[serde(with = "disk_cache::shared_arc")] Arc<types::ClosureSignature>),
    UnknownMember,
    Unknown,
    IndirectValue(Box<types::IndirectCallee>),
    DeferredForwarder(#[serde(with = "disk_cache::shared_arc")] Arc<types::CallbackResult>),
    DeferredCallable {
        #[serde(with = "disk_cache::shared_arc")]
        target: Arc<types::CallbackResult>,
        #[serde(with = "disk_cache::shared_arc::optional")]
        scope: Option<Arc<str>>,
        value: Option<Box<types::IndirectCallee>>,
    },
}

impl NamedCallTarget {
    pub(crate) fn indirect_value(&self) -> Option<&types::IndirectCallee> {
        match self {
            Self::IndirectValue(value) => Some(value),
            Self::DeferredCallable { value, .. } => value.as_deref(),
            _ => None,
        }
    }

    fn callable(target: &types::CallbackResult, scope: Option<&Arc<str>>) -> Self {
        match target {
            types::CallbackResult::FunctionCallable { candidates, .. } => {
                Self::Function(candidates.clone().into_boxed_slice())
            }
            types::CallbackResult::MethodCallable {
                receiver,
                name,
                method_scope,
                method_static,
                late_static,
                first_class,
            } => Self::MethodCallable {
                name: name.clone(),
                receiver: Box::new(receiver.clone()),
                scope: if *first_class {
                    method_scope.clone()
                } else {
                    scope.cloned()
                },
                method_static: *method_static,
                late_static: *late_static,
            },
            types::CallbackResult::ClosureCallable { signature, .. } => {
                Self::Closure(Arc::clone(signature))
            }
            _ => Self::Unknown,
        }
    }

    pub(crate) fn resolve_deferred_callable(
        index: &WorkspaceIndex,
        target: &types::CallbackResult,
        scope: Option<&Arc<str>>,
    ) -> SmallVec<[Self; 1]> {
        let Some(resolved) = target.resolve_current_call_target(index) else {
            return SmallVec::from_buf([Self::Unknown]);
        };
        let mut targets = SmallVec::new();
        resolved.visit_call_targets(&mut |target| targets.push(Self::callable(target, scope)));
        targets
    }
}

pub(crate) fn named_call_targets(
    contexts: &[NsContext],
    call: &CallSite,
) -> SmallVec<[NamedCallTarget; 1]> {
    let mut targets = SmallVec::new();
    match &call.target {
        CallTarget::Function(name) => {
            if let Some(context) = contexts.get(call.ctx as usize) {
                targets.push(NamedCallTarget::Function(
                    context.function_candidates(name).into_boxed_slice(),
                ));
            }
        }
        CallTarget::Method { name, .. } if !name.is_empty() => {
            if let Some(reference) = call.reference {
                targets.push(NamedCallTarget::Member(reference.get() - 1));
            }
        }
        CallTarget::Constructor { class } => {
            targets.push(NamedCallTarget::Constructor(class.clone()));
        }
        CallTarget::AnonymousConstructor { target, .. } => {
            targets.push(NamedCallTarget::AnonymousConstructor(Box::new(
                target.clone(),
            )));
        }
        CallTarget::Method { .. } => targets.push(NamedCallTarget::UnknownMember),
        CallTarget::Callable(target) => {
            return named_callable_targets(
                target,
                call.enclosing_class.as_ref(),
                call.indirect_callee.as_deref(),
            );
        }
    }
    targets
}

pub(super) fn named_callable_targets(
    target: &Arc<types::CallbackResult>,
    scope: Option<&Arc<str>>,
    value: Option<&types::IndirectCallee>,
) -> SmallVec<[NamedCallTarget; 1]> {
    if target.needs_call_resolution() {
        return SmallVec::from_buf([NamedCallTarget::DeferredCallable {
            target: Arc::clone(target),
            scope: scope.cloned(),
            value: value.cloned().map(Box::new),
        }]);
    }
    let mut targets = SmallVec::new();
    target.visit_call_targets(&mut |branch| targets.push(NamedCallTarget::callable(branch, scope)));
    if let [target @ NamedCallTarget::Unknown] = targets.as_mut_slice()
        && let Some(value) = value
    {
        *target = NamedCallTarget::IndirectValue(Box::new(value.clone()));
    }
    targets
}

fn project_named_calls(
    file: &FileIndex,
    calls: &[CallSite],
    mut add: impl FnMut(Key, usize),
) -> Box<[NamedCall]> {
    let mut result = Vec::new();
    for call in calls {
        for forwarded in &call.forwarded {
            add(Key::NamedDeferredCaller, result.len());
            result.push(forwarded.clone());
        }
        let unpacks: Box<[_]> = call
            .args
            .iter()
            .filter(|arg| arg.unpacked_labels().is_empty())
            .filter_map(|arg| arg.named_unpack.clone())
            .collect();
        if unpacks.is_empty() && call.named_labels().next().is_none() {
            continue;
        }
        let targets = named_call_targets(&file.contexts, call);
        let mut keys = SmallVec::<[Key; 2]>::new();
        let mut remember = |key| {
            if !keys.contains(&key) {
                keys.push(key);
            }
        };
        for target in &targets {
            match target {
                NamedCallTarget::Function(names) => {
                    for name in names {
                        remember(Key::NamedFunctionCaller(name.to_ascii_lowercase().into()));
                    }
                }
                NamedCallTarget::Member(index) => {
                    if let Some(member) = file.member_refs.get(*index as usize) {
                        remember(Key::NamedMethodCaller(
                            member.name.to_ascii_lowercase().into(),
                        ));
                    }
                }
                NamedCallTarget::MethodCallable { name, .. } => {
                    remember(Key::NamedMethodCaller(name.to_ascii_lowercase().into()));
                }
                NamedCallTarget::Constructor(_) | NamedCallTarget::AnonymousConstructor(_) => {
                    remember(Key::NamedMethodCaller("__construct".into()));
                }
                NamedCallTarget::Unknown | NamedCallTarget::UnknownMember => {
                    if !unpacks.is_empty() {
                        remember(Key::NamedDeferredCaller);
                    }
                    for (name, _, _, repeated) in call.named_labels() {
                        if repeated {
                            continue;
                        }
                        let key = if matches!(target, NamedCallTarget::UnknownMember) {
                            Key::UnresolvedMethodArgument(name.into())
                        } else {
                            Key::UnresolvedArgument(name.into())
                        };
                        add(key, 0);
                    }
                }
                NamedCallTarget::Closure(_) => {}
                NamedCallTarget::DeferredCallable { .. } | NamedCallTarget::IndirectValue(_) => {
                    remember(Key::NamedDeferredCaller);
                }
                NamedCallTarget::DeferredForwarder(_)
                | NamedCallTarget::ArrayWrapper(_)
                | NamedCallTarget::SharedArraySafety(_) => {
                    remember(Key::NamedDeferredCaller);
                }
            }
        }
        if keys.is_empty() {
            continue;
        }
        for key in keys {
            add(key, result.len());
        }
        result.push(NamedCall {
            targets: targets.into_vec().into_boxed_slice(),
            labels: call
                .named_labels()
                .map(|(name, span, written, repeated)| NamedLabel {
                    name: name.to_owned(),
                    span,
                    repeated,
                    shared: false,
                    raw: (written != name).then(|| written.into()),
                })
                .collect(),
            unpacks,
            forwarded_by: Box::default(),
        });
    }
    result.into_boxed_slice()
}

#[derive(serde::Serialize, serde::Deserialize)]
struct CallDetail {
    span: Span,
    target: CallDetailTarget,
}

#[derive(serde::Serialize, serde::Deserialize)]
enum CallDetailTarget {
    Function { name: u32, preferred: Option<u32> },
    Method { name: u32, receiver: Box<TypeRef> },
    Constructor(u32),
    AnonymousConstructor(Box<AnonymousConstructor>),
    DeferredCallable(#[serde(with = "disk_cache::shared_arc")] Arc<types::CallbackResult>),
}

pub(crate) struct IndexedCall<'a> {
    pub span: Span,
    pub range: Option<Range>,
    pub enclosing: u32,
    pub receiver: CallReceiver<'a>,
}

pub(crate) enum CallReceiver<'a> {
    Function(&'a super::NameRef),
    FunctionNamespace(&'a super::NameRef),
    FunctionCallable(&'a str),
    FunctionFallback(&'a str, &'a str),
    MethodCallable(&'a TypeRef, &'a str),
    DeferredCallable(&'a types::CallbackResult),
    Member(&'a super::MemberRef),
    Constructor(&'a str),
    AnonymousConstructor(&'a AnonymousConstructor),
}

impl CallRecord {
    fn resolve<'a>(&self, file: &'a FileIndex) -> IndexedCall<'a> {
        let (span, receiver, range) = match self.target {
            CallRecordTarget::Function(index) => {
                let reference = &file.name_refs[index as usize];
                (
                    reference.name.span,
                    CallReceiver::Function(reference),
                    file.reference_ranges.get(index as usize),
                )
            }
            CallRecordTarget::FunctionNamespace(index) => {
                let reference = &file.name_refs[index as usize];
                (
                    reference.name.span,
                    CallReceiver::FunctionNamespace(reference),
                    file.reference_ranges.get(index as usize),
                )
            }
            CallRecordTarget::Member(index) => {
                let reference = &file.member_refs[index as usize];
                (
                    reference.span,
                    CallReceiver::Member(reference),
                    file.reference_ranges
                        .get(file.name_refs.len() + index as usize),
                )
            }
            CallRecordTarget::Detailed(index) => {
                let details = file.call_details.as_ref().expect("stored call details");
                let site = &details.sites[index as usize];
                let name_at = |index| details.names[index as usize].as_ref();
                let receiver = match &site.target {
                    CallDetailTarget::Function {
                        name,
                        preferred: None,
                    } => CallReceiver::FunctionCallable(name_at(*name)),
                    CallDetailTarget::Function {
                        name,
                        preferred: Some(preferred),
                    } => CallReceiver::FunctionFallback(name_at(*preferred), name_at(*name)),
                    CallDetailTarget::Method { name, receiver } => {
                        CallReceiver::MethodCallable(receiver, name_at(*name))
                    }
                    CallDetailTarget::Constructor(name) => {
                        CallReceiver::Constructor(name_at(*name))
                    }
                    CallDetailTarget::AnonymousConstructor(target) => {
                        CallReceiver::AnonymousConstructor(target)
                    }
                    CallDetailTarget::DeferredCallable(target) => {
                        CallReceiver::DeferredCallable(target)
                    }
                };
                (site.span, receiver, details.ranges.get(index as usize))
            }
        };
        IndexedCall {
            span,
            range,
            enclosing: self.enclosing,
            receiver,
        }
    }
}

fn project_calls(
    records: &IndexedRecords,
    calls: &[CallSite],
    with_postings: bool,
    add: impl FnMut(Key, usize),
) -> (Box<[CallRecord]>, Option<Box<CallDetails>>) {
    let calls = calls.iter().filter(|call| {
        call.enclosing.is_some()
            || matches!(&call.target, CallTarget::Callable(target) if target.needs_call_resolution())
    });
    let owner = |call: &CallSite| call.enclosing.unwrap_or(usize::MAX);
    if calls.clone().map(owner).is_sorted() {
        return project_ordered_calls(records, calls, with_postings, add);
    }
    // Group nested declarations before assigning posting ordinals. Keep the
    // original traversal order within each owner.
    let mut sorted: Vec<_> = calls.collect();
    sorted.sort_by_key(|call| owner(call));
    project_ordered_calls(records, sorted.into_iter(), with_postings, add)
}

fn project_ordered_calls<'a>(
    records: &IndexedRecords,
    input: impl Iterator<Item = &'a CallSite>,
    with_postings: bool,
    mut add: impl FnMut(Key, usize),
) -> (Box<[CallRecord]>, Option<Box<CallDetails>>) {
    let mut calls = Vec::new();
    let mut names = HashMap::<Box<str>, u32>::new();
    let mut sites = Vec::new();
    for call in input {
        if let CallTarget::Callable(target) = &call.target
            && target.needs_call_resolution()
        {
            if with_postings {
                add(Key::DeferredCaller, calls.len());
            }
            let index = sites.len() as u32;
            sites.push(CallDetail {
                span: call.span,
                target: CallDetailTarget::DeferredCallable(Arc::clone(target)),
            });
            calls.push(CallRecord {
                // Top-level uses appear in references, outside hierarchy groups.
                enclosing: call.enclosing.map_or(u32::MAX, |owner| owner as u32),
                target: CallRecordTarget::Detailed(index),
            });
            continue;
        }
        let Some(enclosing) = call.enclosing else {
            continue;
        };
        let Some(decl) = records.decls.get(enclosing) else {
            continue;
        };
        let reference = || call.reference.expect("direct calls have a reference").get() - 1;
        let mut intern = |name: &str| {
            if let Some(&id) = names.get(name) {
                return id;
            }
            let id = names.len() as u32;
            names.insert(name.into(), id);
            id
        };
        let mut record_details = |target| {
            let index = sites.len() as u32;
            sites.push(CallDetail {
                span: call.span,
                target,
            });
            CallRecordTarget::Detailed(index)
        };
        if let CallTarget::Callable(target) = &call.target {
            target.visit_call_targets(&mut |target| {
                let ordinal = calls.len();
                let detail = match target {
                    types::CallbackResult::FunctionCallable { candidates, .. } => {
                        let Some(name) = candidates.last() else {
                            return;
                        };
                        if with_postings {
                            for candidate in candidates {
                                add(
                                    Key::FunctionCaller(candidate.to_ascii_lowercase().into()),
                                    ordinal,
                                );
                            }
                        }
                        let preferred = match candidates.as_slice() {
                            [preferred, _] => Some(intern(preferred)),
                            _ => None,
                        };
                        CallDetailTarget::Function {
                            name: intern(name),
                            preferred,
                        }
                    }
                    types::CallbackResult::MethodCallable { receiver, name, .. } => {
                        if with_postings {
                            add(Key::MethodCaller(name.to_ascii_lowercase().into()), ordinal);
                        }
                        CallDetailTarget::Method {
                            name: intern(name),
                            receiver: Box::new(receiver.clone()),
                        }
                    }
                    _ => return,
                };
                calls.push(CallRecord {
                    enclosing: enclosing as u32,
                    target: record_details(detail),
                });
            });
            continue;
        }
        let mut add_method = |name: &str| {
            if with_postings {
                add(
                    Key::MethodCaller(name.to_ascii_lowercase().into()),
                    calls.len(),
                );
            }
        };
        let target = match &call.target {
            // Forward lookups recover qualified and fallback names from the
            // reference. Only incoming calls need postings.
            CallTarget::Function(_) if !with_postings => CallRecordTarget::Function(reference()),
            CallTarget::Function(name) => {
                let Some(context) = records.contexts.get(call.ctx as usize) else {
                    continue;
                };
                let mut candidates = context.function_candidates(name);
                let target = if candidates.len() > 1 {
                    CallRecordTarget::FunctionNamespace(reference())
                } else {
                    CallRecordTarget::Function(reference())
                };
                for name in &mut candidates {
                    name.make_ascii_lowercase();
                }
                candidates.dedup();
                for name in candidates {
                    add(Key::FunctionCaller(name.into()), calls.len());
                }
                target
            }
            CallTarget::Callable(_) => unreachable!("callable targets were projected above"),
            CallTarget::Method { receiver, name, .. } => {
                match receiver {
                    Receiver::This | Receiver::SelfType | Receiver::Parent
                        if decl.container.is_some() => {}
                    Receiver::Class(_) | Receiver::New(_) | Receiver::Value(_) => {}
                    _ => continue,
                }
                add_method(name);
                CallRecordTarget::Member(reference())
            }
            CallTarget::Constructor { class } => {
                add_method("__construct");
                record_details(CallDetailTarget::Constructor(intern(class)))
            }
            CallTarget::AnonymousConstructor { target, .. } => {
                add_method("__construct");
                record_details(CallDetailTarget::AnonymousConstructor(Box::new(
                    target.clone(),
                )))
            }
        };
        calls.push(CallRecord {
            enclosing: enclosing as u32,
            target,
        });
    }
    let details = (!sites.is_empty()).then(|| {
        let mut call_names = vec![Box::default(); names.len()];
        for (name, id) in names {
            call_names[id as usize] = name;
        }
        Box::new(CallDetails {
            sites: sites.into_boxed_slice(),
            names: call_names.into_boxed_slice(),
            ranges: ReferenceRanges::default(),
        })
    });
    (calls.into_boxed_slice(), details)
}

/// A record inside a file. `index` points into that file's declaration,
/// reference, call-site or heritage list, matching the key space.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DeclLocation {
    pub path: PathBuf,
    pub index: usize,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    Class(Box<str>),
    ClassAlias(Box<str>),
    ClassAliasTarget(Box<str>),
    ReturnOverride(Box<str>),
    ExpectedArguments(Box<(String, usize)>),
    ExpectedReturnValues(Box<str>),
    ExitPoint(Box<str>),
    ArgumentSet(Box<str>),
    /// heritage edges of a child class
    Parent(Box<str>),
    Function(Box<str>),
    Constant(Box<str>),
    DefinedConstant(Box<str>),
    Member(Box<str>),
    Ref(RefKind, Box<str>),
    MemberRef(MemberKind, Box<str>),
    FunctionCaller(Box<str>),
    NamedFunctionCaller(Box<str>),
    NamedMethodCaller(Box<str>),
    UnresolvedArgument(Box<str>),
    UnresolvedMethodArgument(Box<str>),
    MethodCaller(Box<str>),
    TraitAliasSource(Box<str>),
    Subclass(Box<str>),
    DeferredCaller,
    NamedDeferredCaller,
}

fn member_key(class: &str, kind: MemberKind, name: &str) -> Key {
    let (prefix, name) = match kind {
        MemberKind::Method => ("method", std::borrow::Cow::Owned(name.to_lowercase())),
        MemberKind::Property => ("property", std::borrow::Cow::Borrowed(name)),
        MemberKind::ClassConst => ("const", std::borrow::Cow::Borrowed(name)),
    };
    Key::Member(format!("{prefix}:{}::{name}", class.to_lowercase()).into())
}

pub(crate) enum ReferenceKind {
    Named(RefKind),
    Member(MemberKind),
}

// Workers prepare keys before knowing which live index epoch will use them.
static POSTING_HASHER: LazyLock<RandomState> = LazyLock::new(RandomState::new);

#[derive(serde::Deserialize)]
#[serde(from = "(Key, SmallVec<[u32; 1]>)")]
struct PreparedPosting {
    key: PostingKey,
    indices: SmallVec<[u32; 1]>,
}

impl From<(Key, SmallVec<[u32; 1]>)> for PreparedPosting {
    fn from((value, indices): (Key, SmallVec<[u32; 1]>)) -> Self {
        let hash = POSTING_HASHER.hash_one(&value);
        Self {
            key: PostingKey { value, hash },
            indices,
        }
    }
}

// Group postings while analyzing source. Cached postings are already grouped.
#[derive(Default)]
struct PostingBuilder {
    entries: Vec<PreparedPosting>,
    ordinals: HashTable<usize>,
    posting_count: usize,
}

pub(crate) struct PreparedFile {
    pub file: FileIndex,
    entries: Vec<PreparedPosting>,
    posting_count: usize,
}

/// Cache hits bypass parsing. The scan limits concurrent misses and runs
/// at most one large source analysis at a time.
pub(crate) struct ScanParseBudget {
    state: Mutex<ParseBudgetState>,
    ready: Condvar,
}

pub(crate) const LARGE_SOURCE_BYTES: u64 = 512 * 1024;

struct ParseBudgetState {
    available: usize,
    large_active: bool,
}

struct ParsePermit<'a> {
    budget: &'a ScanParseBudget,
    large: bool,
}

impl ScanParseBudget {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            state: Mutex::new(ParseBudgetState {
                available: capacity,
                large_active: false,
            }),
            ready: Condvar::new(),
        }
    }

    fn acquire(&self, bytes: u64) -> ParsePermit<'_> {
        let large = bytes >= LARGE_SOURCE_BYTES;
        let state = self.state.lock().expect("scan parse budget");
        let mut state = self
            .ready
            .wait_while(state, |state| {
                state.available == 0 || (large && state.large_active)
            })
            .expect("scan parse budget");
        state.large_active |= large;
        state.available -= 1;
        ParsePermit {
            budget: self,
            large,
        }
    }
}

impl Drop for ParsePermit<'_> {
    fn drop(&mut self) {
        let mut state = self.budget.state.lock().expect("scan parse budget");
        state.available += 1;
        state.large_active &= !self.large;
        drop(state);
        self.budget.ready.notify_all();
    }
}

impl PostingBuilder {
    fn add(&mut self, key: Key, index: usize) {
        use hashbrown::hash_table::Entry;
        let hash = POSTING_HASHER.hash_one(&key);
        let ordinal = match self.ordinals.entry(
            hash,
            |&ordinal| self.entries[ordinal].key.value == key,
            |&ordinal| self.entries[ordinal].key.hash,
        ) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                let ordinal = self.entries.len();
                self.entries.push(PreparedPosting {
                    key: PostingKey { value: key, hash },
                    indices: SmallVec::new(),
                });
                entry.insert(ordinal);
                ordinal
            }
        };
        self.entries[ordinal]
            .indices
            .push(u32::try_from(index).expect("file has too many index entries"));
        self.posting_count += 1;
    }
}

impl PreparedFile {
    pub fn new(
        path: PathBuf,
        vendor: bool,
        len: u64,
        modified: Option<SystemTime>,
        analysis: impl Borrow<FileAnalysis>,
    ) -> Self {
        let analysis = analysis.borrow();
        let file = FileIndex::new(path, vendor, len, modified, analysis);
        let (file, postings) = Self::project(file, &analysis.calls);
        Self::finish(file, postings)
    }

    fn project(mut file: FileIndex, calls: &[CallSite]) -> (FileIndex, PostingBuilder) {
        let mut postings = PostingBuilder::default();
        let (projected_calls, call_details) =
            project_calls(&file, calls, !file.vendor, |key, index| {
                postings.add(key, index);
            });
        file.calls = projected_calls;
        file.call_details = call_details;
        file.named_calls = project_named_calls(&file, calls, |key, index| {
            postings.add(key, index);
        });
        (file, postings)
    }

    fn finish(file: FileIndex, mut postings: PostingBuilder) -> Self {
        Self::add_symbol_postings(&file, &mut postings);
        Self {
            file,
            entries: postings.entries,
            posting_count: postings.posting_count,
        }
    }

    fn add_symbol_postings(file: &FileIndex, postings: &mut PostingBuilder) {
        let mut add = |key, index| postings.add(key, index);
        if let Some(metadata) = &file.metadata {
            for (index, rule) in metadata.return_overrides.iter().enumerate() {
                add(Key::ReturnOverride(rule.target.clone().into()), index);
            }
            for (index, rule) in metadata.expected_arguments.iter().enumerate() {
                add(
                    Key::ExpectedArguments(Box::new((rule.target.clone(), rule.position))),
                    index,
                );
            }
            for (index, rule) in metadata.expected_return_values.iter().enumerate() {
                add(Key::ExpectedReturnValues(rule.target.clone().into()), index);
            }
            for (index, exit) in metadata.exit_points.iter().enumerate() {
                add(Key::ExitPoint(exit.target.clone().into()), index);
            }
            for (index, set) in metadata.argument_sets.iter().enumerate() {
                add(Key::ArgumentSet(set.name.as_ref().into()), index);
            }
        }
        for (index, constant) in file.defined_constants.iter().enumerate() {
            add(
                Key::DefinedConstant(super::resolve::constant_key(&constant.name).into()),
                index,
            );
        }
        for (index, alias) in file.class_aliases.iter().enumerate() {
            add(Key::ClassAlias(alias.name.clone().into()), index);
            add(
                Key::ClassAliasTarget(alias.target.to_lowercase().into()),
                index,
            );
        }
        for (index, decl) in file.decls.iter().enumerate() {
            if decl.kind == DeclKind::Method && decl.container.is_none() {
                continue;
            }
            if file.vendor
                && !(decl.kind.is_class_like()
                    || decl.kind.is_member()
                    || matches!(decl.kind, DeclKind::Function | DeclKind::Constant))
            {
                continue;
            }
            add(decl_key(decl), index);
            if !file.trait_method_rules.is_empty() && decl.kind.is_class_like() {
                let mut sources = SmallVec::<[&str; 4]>::new();
                for rule in file
                    .trait_method_rules
                    .get(&decl.fqn.to_lowercase())
                    .into_iter()
                    .flatten()
                {
                    if let super::TraitMethodRule::Alias(alias) = rule
                        && !sources.contains(&alias.method.as_str())
                    {
                        sources.push(&alias.method);
                        add(
                            Key::TraitAliasSource(alias.method.to_ascii_lowercase().into()),
                            index,
                        );
                    }
                }
            }
        }
        if !file.vendor {
            for (index, reference) in file.name_refs.iter().enumerate() {
                let Some(context) = file.contexts.get(reference.ctx as usize) else {
                    continue;
                };
                let names = match reference.kind {
                    RefKind::Class => vec![context.class_name(&reference.name)],
                    RefKind::Function => context.function_candidates(&reference.name),
                    RefKind::Const => context.const_candidates(&reference.name),
                };
                for name in names {
                    add(
                        Key::Ref(reference.kind, ref_name_key(reference.kind, &name).into()),
                        index,
                    );
                }
            }
            for (index, reference) in file.member_refs.iter().enumerate() {
                if !reference.name.is_empty() || reference.kind == MemberKind::Property {
                    add(
                        Key::MemberRef(
                            reference.kind,
                            member_ref_name(reference.kind, &reference.name).into(),
                        ),
                        index,
                    );
                }
            }
        }
        for (index, heritage) in file.heritage.iter().enumerate() {
            add(Key::Subclass(heritage.parent.clone().into()), index);
            add(Key::Parent(heritage.child.clone().into()), index);
        }
    }

    pub(crate) fn posting_count(&self) -> usize {
        self.posting_count
    }

    pub fn read(path: PathBuf, vendor: bool, config: &Config) -> Option<Self> {
        Self::read_cached(path, vendor, config, None, None)
    }

    pub(crate) fn read_cached(
        path: PathBuf,
        vendor: bool,
        config: &Config,
        cache: Option<&disk_cache::DiskCache>,
        parse_budget: Option<&ScanParseBudget>,
    ) -> Option<Self> {
        let restoring =
            parse_budget.is_some() && cache.is_some_and(disk_cache::DiskCache::has_snapshots);
        let (input, metadata) = open_index_source(&path, config.max_file_size, restoring)?;
        let len = metadata.len();
        // Bound the read also when an editor grows the already opened file.
        let mut source = Vec::with_capacity(usize::try_from(len).ok()?.checked_add(1)?);
        input
            .take(config.max_file_size.saturating_add(1))
            .read_to_end(&mut source)
            .ok()?;
        let len = source.len() as u64;
        if len > config.max_file_size {
            return None;
        }
        if is_drupal_source(&path) && !contains_php_tag(&source, config.short_open_tag) {
            return None;
        }
        let modified = metadata.modified().ok();
        let entry = cache.map(|cache| {
            let entry = cache.entry(&path, vendor, config, &source);
            let prepared = cache.load(&entry, &path);
            if prepared.is_some() {
                cache.record_hit();
            }
            (entry, prepared)
        });
        if let Some((_, Some(mut prepared))) = entry {
            prepared.file.modified = modified;
            prepared.file.len = len;
            return Some(prepared);
        }
        let prepared = {
            let _permit = parse_budget.map(|budget| budget.acquire(len));
            Self::from_source(path, vendor, len, modified, source, config)
        };
        if let (Some(cache), Some((entry, None))) = (cache, entry) {
            cache.save(entry, &prepared);
        }
        Some(prepared)
    }

    fn from_source(
        path: PathBuf,
        vendor: bool,
        len: u64,
        modified: Option<SystemTime>,
        source: Vec<u8>,
        config: &Config,
    ) -> Self {
        let mut analysis = super::analyze_at(&path, &source, config.into());
        let mut file = FileIndex::new(path, vendor, len, modified, &analysis);
        let positions = std::str::from_utf8(&source)
            .ok()
            .map(|text| (text, LineIndex::new(text)));
        let range = positions.as_ref().map(|(text, lines)| {
            move |span: Span| {
                Range::new(
                    lines.position(text, span.start as usize),
                    lines.position(text, span.end as usize),
                )
            }
        });
        if let (Some((text, _)), Some(range)) = (&positions, range) {
            file.syntax_diagnostics = analysis
                .syntax_errors()
                .map(|error| (range(error.span(text)), error.message.clone()))
                .collect();
            file.version_diagnostics = analysis
                .versioned_syntax
                .iter()
                .map(|syntax| analysis.version_diagnostic(range(syntax.span), syntax))
                .collect();
            if !vendor && config.diagnostics.undefined_variable && analysis.parse_error.is_none() {
                file.variable_diagnostics =
                    IndexedVariableDiagnostics::collect(&analysis, source.len(), range);
            }
        }
        // Closed-file indexing retains the shared records and projected
        // calls. Release request-only facts before allocating postings.
        let calls = std::mem::take(&mut analysis.calls);
        drop(analysis);
        let (mut file, postings) = Self::project(file, &calls);
        drop(calls);
        if let Some(range) = range {
            file.declaration_ranges = DeclarationRanges::new(file.decls.iter().map(|decl| {
                let body = decl.kind.is_class_like()
                    || matches!(decl.kind, DeclKind::Function | DeclKind::Method);
                (range(decl.name_span), body.then(|| range(decl.span)))
            }));
            file.alias_ranges = file
                .trait_method_rules
                .values()
                .flatten()
                .filter_map(|rule| match rule {
                    super::TraitMethodRule::Alias(alias) => Some((alias.span, range(alias.span))),
                    _ => None,
                })
                .collect();
            if !vendor {
                let spans = file
                    .name_refs
                    .iter()
                    .map(|reference| reference.name.span)
                    .chain(file.member_refs.iter().map(|reference| reference.span));
                file.reference_ranges = ReferenceRanges::new(spans.map(range));
            }
            if let Some(details) = file.call_details.as_mut() {
                details.ranges =
                    ReferenceRanges::new(details.sites.iter().map(|site| range(site.span)));
            }
        }
        drop(positions);
        drop(source);
        Self::finish(file, postings)
    }
}

fn open_index_source(
    path: &Path,
    limit: u64,
    discovered: bool,
) -> Option<(std::fs::File, std::fs::Metadata)> {
    // The scan has already checked the directory entry's kind. Recheck on
    // the open descriptor so length and timestamps describe the bytes read.
    #[cfg(unix)]
    if discovered {
        use std::os::unix::fs::OpenOptionsExt;
        if let Ok((input, metadata)) = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
            .open(path)
            .and_then(|input| input.metadata().map(|metadata| (input, metadata)))
        {
            return (metadata.is_file() && metadata.len() <= limit).then_some((input, metadata));
        }
        // Retry with the ordinary file check when the fast open fails,
        // including when a discovered file has become a symlink.
    }
    #[cfg(not(unix))]
    let _ = discovered;
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > limit {
        return None;
    }
    Some((std::fs::File::open(path).ok()?, metadata))
}

struct IndexedFile {
    data: FileIndex,
    keys: Box<[Arc<PostingKey>]>,
    posting_count: usize,
    path_hash: u64,
}

struct PostingKey {
    value: Key,
    hash: u64,
}

#[derive(Clone, Copy)]
struct Posting {
    file: u32,
    index: u32,
}

#[derive(Clone, Copy)]
pub(crate) struct IndexedCallId(Posting);

struct PostingList {
    key: Arc<PostingKey>,
    postings: SmallVec<[Posting; 1]>,
}

// Keep a table growth local to one shard when the message loop
// publishes an indexed file.
const POSTING_SHARDS: usize = 32;

struct PostingIndex {
    shards: [HashTable<PostingList>; POSTING_SHARDS],
    may_have_aliases: bool,
    may_have_return_overrides: bool,
    may_have_expected_arguments: bool,
    may_have_expected_return_values: bool,
    may_have_exit_points: bool,
}

impl PostingIndex {
    fn new() -> Self {
        Self {
            shards: std::array::from_fn(|_| HashTable::new()),
            may_have_aliases: false,
            may_have_return_overrides: false,
            may_have_expected_arguments: false,
            may_have_expected_return_values: false,
            may_have_exit_points: false,
        }
    }

    fn shard(hash: u64) -> usize {
        // Leave the low bucket bits and the high control-byte bits available
        // to the hash table even after routing to a shard.
        ((hash >> 32) as usize) & (POSTING_SHARDS - 1)
    }

    fn get(&self, key: &Key) -> Option<&[Posting]> {
        let hash = POSTING_HASHER.hash_one(key);
        self.shards[Self::shard(hash)]
            .find(hash, |entry| entry.key.value == *key)
            .map(|entry| entry.postings.as_slice())
    }

    fn append(&mut self, key: PostingKey) -> &mut PostingList {
        self.may_have_aliases |= matches!(key.value, Key::ClassAlias(_));
        self.may_have_return_overrides |= matches!(key.value, Key::ReturnOverride(_));
        self.may_have_expected_arguments |= matches!(key.value, Key::ExpectedArguments(..));
        self.may_have_expected_return_values |= matches!(key.value, Key::ExpectedReturnValues(_));
        self.may_have_exit_points |= matches!(key.value, Key::ExitPoint(_));
        let hash = key.hash;
        let shard = Self::shard(hash);
        match self.shards[shard].find_entry(hash, |entry| entry.key.value == key.value) {
            Ok(entry) => entry.into_mut(),
            Err(entry) => entry
                .into_table()
                .insert_unique(
                    hash,
                    PostingList {
                        key: Arc::new(key),
                        postings: SmallVec::new(),
                    },
                    // Growing a shard does not hash its existing strings again.
                    |entry| entry.key.hash,
                )
                .into_mut(),
        }
    }

    fn existing(&mut self, key: &PostingKey) -> Option<OccupiedEntry<'_, PostingList>> {
        let shard = Self::shard(key.hash);
        self.shards[shard]
            .find_entry(key.hash, |entry| std::ptr::eq(entry.key.as_ref(), key))
            .ok()
    }

    fn posting_count(&self, key: &PostingKey) -> usize {
        self.shards[Self::shard(key.hash)]
            .find(key.hash, |entry| std::ptr::eq(entry.key.as_ref(), key))
            .expect("indexed file owns the posting key")
            .postings
            .len()
    }

    fn clear(&mut self) {
        self.may_have_aliases = false;
        self.may_have_return_overrides = false;
        self.may_have_expected_arguments = false;
        self.may_have_expected_return_values = false;
        self.may_have_exit_points = false;
        for shard in &mut self.shards {
            shard.clear();
        }
    }
}

struct StagedFile {
    id: u32,
    discarding: bool,
    file: FileIndex,
    entries: std::vec::IntoIter<PreparedPosting>,
    keys: Vec<Arc<PostingKey>>,
    remaining_indices: Option<smallvec::IntoIter<[u32; 1]>>,
    posting_count: usize,
}

struct RetiredFile {
    id: u32,
    keys: std::vec::IntoIter<Arc<PostingKey>>,
    current: Option<PostingCleanup>,
}

struct PostingCleanup {
    key: Arc<PostingKey>,
    visited: usize,
    kept: usize,
}

pub struct WorkspaceIndex {
    pub(crate) builtins: super::builtins::Catalog,
    pub root: Option<PathBuf>,
    // The path itself lives in the indexed file. Reuse its hash on table growth.
    file_ids: HashTable<u32>,
    files: HashMap<u32, IndexedFile>,
    next_file_id: u32,
    keys: PostingIndex,
    staged: Option<StagedFile>,
    retired: VecDeque<RetiredFile>,
    pending: VecDeque<(PathBuf, bool)>,
    pub overflowed: bool,
    /// Bumped whenever a file enters or leaves the index, so caches that
    /// depend on cross-file resolution can notice.
    epoch: u64,
}

impl WorkspaceIndex {
    pub(crate) fn function_references<'a>(
        &'a self,
        name: &'a str,
    ) -> impl Iterator<Item = (&'a FileIndex, usize)> + 'a {
        // Vendor files keep their reference rows, without reference postings.
        let vendor =
            self.files()
                .filter(|file| file.vendor)
                .flat_map(move |file| {
                    file.name_refs
                        .iter()
                        .enumerate()
                        .filter_map(move |(ordinal, reference)| {
                            (reference.kind == RefKind::Function
                                && !reference.is_import
                                && file.contexts.get(reference.ctx as usize).is_some_and(
                                    |context| {
                                        context
                                            .function_candidates(&reference.name)
                                            .iter()
                                            .any(|candidate| candidate.eq_ignore_ascii_case(name))
                                    },
                                ))
                            .then_some((file, ordinal))
                        })
                });
        self.reference_entries(ReferenceKind::Named(RefKind::Function), name)
            .chain(vendor)
    }

    pub(crate) fn named_callers(
        &self,
        kind: DeclKind,
        name: &str,
    ) -> impl Iterator<Item = (&FileIndex, &NamedCall)> {
        let name = name.to_ascii_lowercase();
        let key = if kind == DeclKind::Function {
            Key::NamedFunctionCaller(name.into())
        } else {
            Key::NamedMethodCaller(name.into())
        };
        self.entries(&key)
            .map(|(file, index)| (file, &file.named_calls[index]))
    }

    pub(crate) fn named_deferred_callers(&self) -> impl Iterator<Item = (&FileIndex, &NamedCall)> {
        self.entries(&Key::NamedDeferredCaller)
            .map(|(file, index)| (file, &file.named_calls[index]))
    }

    pub(crate) fn has_unresolved_argument(&self, kind: DeclKind, name: &str) -> bool {
        self.postings(&Key::UnresolvedArgument(name.into()))
            .next()
            .is_some()
            || (kind == DeclKind::Method
                && self
                    .postings(&Key::UnresolvedMethodArgument(name.into()))
                    .next()
                    .is_some())
    }

    pub fn new() -> Self {
        Self {
            builtins: Default::default(),
            root: None,
            file_ids: HashTable::new(),
            files: HashMap::new(),
            next_file_id: 0,
            keys: PostingIndex::new(),
            staged: None,
            retired: VecDeque::new(),
            pending: VecDeque::new(),
            overflowed: false,
            epoch: 0,
        }
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn with_root(root: PathBuf, config: &Config) -> Self {
        let mut index = Self::new();
        index.set_root(root, config);
        index
    }

    pub fn set_root(&mut self, root: PathBuf, config: &Config) {
        self.builtins = super::builtins::Catalog::new(config.php_version);
        self.clear();
        self.root = Some(root.clone());
        self.add_root(&root, config);
    }

    /// Drops every file and queued path, keeping no root.
    pub fn clear(&mut self) {
        self.epoch += 1;
        self.file_ids.clear();
        self.files.clear();
        self.next_file_id = 0;
        self.keys.clear();
        self.staged = None;
        self.retired.clear();
        self.pending.clear();
        self.root = None;
        self.overflowed = false;
    }

    /// Starts a new epoch while letting the caller retire the old index elsewhere.
    pub(crate) fn replace_with_empty(&mut self) -> Self {
        let mut empty = Self::new();
        empty.epoch = self.epoch + 1;
        std::mem::replace(self, empty)
    }

    /// Queues the PHP files under `root`. Files already indexed are skipped
    /// when their batch runs, so adding an overlapping root is harmless.
    pub fn add_root(&mut self, root: &Path, config: &Config) {
        let (files, truncated) = collect_files(root, config);
        self.overflowed |= truncated;
        self.pending.extend(files);
    }

    /// Drops every file and queued path under `root`.
    pub fn remove_root(&mut self, root: &Path) {
        let paths: Vec<PathBuf> = self
            .files()
            .map(|file| &file.path)
            .filter(|path| path.starts_with(root))
            .cloned()
            .collect();
        for path in paths {
            self.remove(&path);
        }
        self.pending.retain(|(path, _)| !path.starts_with(root));
    }

    pub fn files(&self) -> impl Iterator<Item = &FileIndex> {
        self.files.values().map(|file| &file.data)
    }

    pub(crate) fn files_by_id(&self) -> impl Iterator<Item = (u32, &FileIndex)> {
        self.files.iter().map(|(&id, file)| (id, &file.data))
    }

    pub(crate) fn file_by_id(&self, id: u32) -> Option<&FileIndex> {
        self.files.get(&id).map(|file| &file.data)
    }

    pub(crate) fn file_id(&self, path: &Path) -> Option<u32> {
        self.file_ids
            .find(POSTING_HASHER.hash_one(path), |id| {
                self.files[id].data.path == path
            })
            .copied()
    }

    /// Republishing a shared declaration can change the order of its
    /// candidates, even if the declarations themselves have not changed.
    pub(crate) fn has_competing_declarations(&self, path: &Path) -> bool {
        let Some(id) = self.file_id(path) else {
            return false;
        };
        self.files[&id].keys.iter().any(|key| {
            matches!(
                key.value,
                Key::Class(_)
                    | Key::ClassAlias(_)
                    | Key::Function(_)
                    | Key::Constant(_)
                    | Key::DefinedConstant(_)
                    | Key::Member(_)
                    | Key::Parent(_)
            ) && self.postings(&key.value).any(|posting| posting.file != id)
        })
    }

    /// Return matching workspace declarations in their existing browse order.
    /// A match may depend on the spelling of an individual declaration, in
    /// which case a preceding duplicate can still hide it.
    pub(crate) fn matching_workspace_symbols<'a>(
        &'a self,
        matches: impl Fn(&Decl) -> Option<bool> + 'a,
    ) -> impl Iterator<Item = (&'a FileIndex, usize, &'a Decl)> + 'a {
        let mut seen = HashSet::new();
        let mut file_order = None;
        self.files()
            .flat_map(|file| {
                file.workspace_symbols()
                    .map(move |(ordinal, decl)| (file, ordinal, decl))
            })
            .filter(move |(_, _, decl)| {
                let Some(spelling_sensitive) = matches(decl) else {
                    return false;
                };
                let key = decl_key(decl);
                if spelling_sensitive
                    && self.completion_is_shadowed(&key, &matches, &mut file_order)
                {
                    return false;
                }
                seen.insert(key)
            })
    }

    fn completion_is_shadowed(
        &self,
        key: &Key,
        matches: &impl Fn(&Decl) -> Option<bool>,
        file_order: &mut Option<HashMap<u32, usize>>,
    ) -> bool {
        let Some(postings) = self.keys.get(key).filter(|entries| entries.len() > 1) else {
            return false;
        };
        // A staged file has no published data. Its postings must not shadow
        // an open or otherwise already published declaration.
        let declarations = || {
            postings.iter().filter_map(|posting| {
                let file = self.files.get(&posting.file)?;
                Some((posting, &file.data.decls[posting.index as usize]))
            })
        };
        if !declarations().any(|(_, decl)| matches(decl).is_none()) {
            return false;
        }
        let order = file_order.get_or_insert_with(|| {
            self.files
                .keys()
                .enumerate()
                .map(|(rank, id)| (*id, rank))
                .collect()
        });
        declarations()
            .min_by_key(|(posting, _)| (order[&posting.file], posting.index))
            .is_some_and(|(_, decl)| matches(decl).is_none())
    }

    pub fn file(&self, path: &Path) -> Option<&FileIndex> {
        self.file_by_id(self.file_id(path)?)
    }

    pub fn is_indexed(&self, path: &Path) -> bool {
        self.file_id(path).is_some()
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub fn index_file(
        &mut self,
        path: PathBuf,
        vendor: bool,
        len: u64,
        modified: Option<SystemTime>,
        analysis: impl Borrow<FileAnalysis>,
    ) {
        self.insert_prepared(PreparedFile::new(path, vendor, len, modified, analysis));
    }

    pub(crate) fn insert_prepared(&mut self, prepared: PreparedFile) {
        let PreparedFile {
            file,
            entries,
            posting_count,
        } = prepared;
        let (id, keys) = if let Some((id, prior)) = self.take_indexed_file(&file.path) {
            let mut keys = prior.keys.into_vec();
            // Only replacement needs to match old keys with new entries.
            let mut remaining = HashTable::with_capacity(entries.len());
            for entry in entries {
                remaining.insert_unique(entry.key.hash, entry, |entry| entry.key.hash);
            }
            keys.retain(|key| {
                if let Ok(entry) =
                    remaining.find_entry(key.hash, |entry| entry.key.value == key.value)
                {
                    self.replace_postings(id, key, entry.remove().0.indices);
                    true
                } else {
                    self.remove_postings(id, key);
                    false
                }
            });
            keys.extend(
                remaining
                    .into_iter()
                    .map(|entry| self.add_postings(id, entry)),
            );
            (id, keys)
        } else {
            let id = self.allocate_file_id();
            (
                id,
                entries
                    .into_iter()
                    .map(|posting| self.add_postings(id, posting))
                    .collect(),
            )
        };
        self.publish_file(id, file, keys.into_boxed_slice(), posting_count);
    }

    pub(crate) fn stage_prepared(&mut self, prepared: PreparedFile) {
        assert!(self.staged.is_none());
        self.staged = Some(StagedFile {
            id: self.allocate_file_id(),
            discarding: false,
            file: prepared.file,
            keys: Vec::with_capacity(prepared.entries.len()),
            entries: prepared.entries.into_iter(),
            remaining_indices: None,
            posting_count: prepared.posting_count,
        });
    }

    pub(crate) fn staged_path(&self) -> Option<&Path> {
        self.staged
            .as_ref()
            .map(|pending| pending.file.path.as_path())
    }

    pub(crate) fn has_pending_publication(&self) -> bool {
        self.staged.is_some() || !self.retired.is_empty()
    }

    pub(crate) fn update_exceeds_budget(
        &self,
        path: &Path,
        new_postings: usize,
        budget: usize,
    ) -> bool {
        let Some(mut remaining) = budget.checked_sub(new_postings) else {
            return true;
        };
        let Some(id) = self.file_id(path) else {
            return false;
        };
        let old = &self.files[&id];
        if old.posting_count > remaining {
            return true;
        }
        // Replacing or deleting a file inspects its shared lists, even when
        // the file is responsible for only one reference in a long list.
        for key in &old.keys {
            let Some(left) = remaining.checked_sub(self.keys.posting_count(key)) else {
                return true;
            };
            remaining = left;
        }
        false
    }

    /// Remove the file from lookups immediately and clean up its keys in slices.
    pub(crate) fn stage_removal(&mut self, path: &Path) {
        self.retire_file(path);
        self.epoch += 1;
    }

    fn retire_file(&mut self, path: &Path) {
        if let Some((id, old)) = self.take_indexed_file(path) {
            self.retired.push_back(RetiredFile {
                id,
                keys: old.keys.into_vec().into_iter(),
                current: None,
            });
        }
    }

    /// Returns true when publication and any posting cleanup are complete.
    pub(crate) fn advance_staged(&mut self, budget: usize, discard: bool) -> bool {
        if let Some(staged) = &mut self.staged {
            staged.discarding |= discard;
        }
        if let Some(mut retired) = self.retired.pop_front() {
            self.clean_retired_postings(&mut retired, budget);
            if retired.current.is_some() || retired.keys.len() != 0 {
                self.retired.push_front(retired);
            }
            return !self.has_pending_publication();
        }
        let mut pending = self.staged.take().expect("a file is staged");
        if pending.discarding {
            pending.remaining_indices = None;
            pending.entries.by_ref().take(budget).for_each(drop);
            if pending.entries.len() > 0 {
                self.staged = Some(pending);
                return false;
            }
            if !pending.keys.is_empty() {
                self.retired.push_back(RetiredFile {
                    id: pending.id,
                    keys: pending.keys.into_iter(),
                    current: None,
                });
                return false;
            }
            return true;
        }
        self.install_staged_postings(&mut pending, budget);
        if pending.entries.len() > 0 || pending.remaining_indices.is_some() {
            self.staged = Some(pending);
            return false;
        }
        self.retire_file(&pending.file.path);
        self.publish_file(
            pending.id,
            pending.file,
            pending.keys.into_boxed_slice(),
            pending.posting_count,
        );
        self.retired.is_empty()
    }

    fn clean_retired_postings(&mut self, retired: &mut RetiredFile, mut budget: usize) {
        while budget > 0 {
            let Some(mut cleanup) = retired.current.take().or_else(|| {
                retired.keys.next().map(|key| PostingCleanup {
                    key,
                    visited: 0,
                    kept: 0,
                })
            }) else {
                break;
            };
            let Some(mut entry) = self.keys.existing(&cleanup.key) else {
                budget -= 1;
                continue;
            };
            let postings = &mut entry.get_mut().postings;
            let count = budget.min(postings.len() - cleanup.visited);
            budget -= count.max(1);
            let end = cleanup.visited + count;
            // Keep the retired ID in the holes so lookup filters them even
            // while this list is being compacted.
            for position in cleanup.visited..end {
                if postings[position].file != retired.id {
                    if cleanup.kept != position {
                        postings.swap(cleanup.kept, position);
                    }
                    cleanup.kept += 1;
                }
            }
            if end != postings.len() {
                cleanup.visited = end;
                retired.current = Some(cleanup);
                break;
            }
            postings.truncate(cleanup.kept);
            if postings.is_empty() {
                entry.remove();
            }
        }
    }

    fn install_staged_postings(&mut self, pending: &mut StagedFile, mut budget: usize) {
        if let Some(indices) = &mut pending.remaining_indices {
            let key = pending.keys.last().expect("partially installed key");
            let postings = &mut self
                .keys
                .existing(key)
                .expect("pending posting key")
                .into_mut()
                .postings;
            // Open-buffer updates can add postings between slices. Keep
            // each file's postings contiguous for replacement and lookup.
            let end = postings
                .iter()
                .rposition(|posting| posting.file == pending.id)
                .expect("installed posting");
            let count = budget.min(indices.len());
            postings.extend(indices.by_ref().take(count).map(|index| Posting {
                file: pending.id,
                index,
            }));
            postings[end + 1..].rotate_right(count);
            budget -= count;
            if indices.len() == 0 {
                pending.remaining_indices = None;
            }
        }
        while budget > 0 {
            let Some(PreparedPosting { key, indices }) = pending.entries.next() else {
                break;
            };
            let mut indices = indices.into_iter();
            let count = budget.min(indices.len());
            pending.keys.push(self.add_postings_for_key(
                pending.id,
                key,
                indices.by_ref().take(count),
            ));
            budget -= count;
            if indices.len() > 0 {
                pending.remaining_indices = Some(indices);
            }
        }
    }

    fn allocate_file_id(&mut self) -> u32 {
        let id = self.next_file_id;
        self.next_file_id = id.checked_add(1).expect("workspace file index exhausted");
        id
    }

    fn add_postings(&mut self, id: u32, posting: PreparedPosting) -> Arc<PostingKey> {
        let PreparedPosting { key, indices } = posting;
        self.add_postings_for_key(id, key, indices)
    }

    fn add_postings_for_key(
        &mut self,
        id: u32,
        key: PostingKey,
        indices: impl IntoIterator<Item = u32>,
    ) -> Arc<PostingKey> {
        let entry = self.keys.append(key);
        entry
            .postings
            .extend(indices.into_iter().map(|index| Posting { file: id, index }));
        Arc::clone(&entry.key)
    }

    fn replace_postings(&mut self, id: u32, key: &PostingKey, indices: SmallVec<[u32; 1]>) {
        let compacting = self.rewind_cleanup(key);
        let Some(entry) = self.keys.existing(key) else {
            unreachable!("committed file owns a posting for this key");
        };
        let postings = &mut entry.into_mut().postings;
        // A replacement follows other published files for a duplicate key.
        // If this file already owns the suffix, keep it when its ordinals
        // still describe the new records, or overwrite it in place.
        // During retirement, a file's live postings may straddle the holes
        // between the compacted prefix and the unvisited suffix.
        if !compacting && postings.last().is_some_and(|posting| posting.file == id) {
            let start = postings
                .iter()
                .rposition(|posting| posting.file != id)
                .map_or(0, |previous| previous + 1);
            if postings[start..]
                .iter()
                .map(|posting| posting.index)
                .eq(indices.iter().copied())
            {
                return;
            }
            postings.truncate(start);
        } else {
            postings.retain(|posting| posting.file != id);
        }
        postings.extend(indices.into_iter().map(|index| Posting { file: id, index }));
    }

    fn publish_file(
        &mut self,
        id: u32,
        file: FileIndex,
        keys: Box<[Arc<PostingKey>]>,
        posting_count: usize,
    ) {
        let path_hash = POSTING_HASHER.hash_one(&file.path);
        self.files.insert(
            id,
            IndexedFile {
                data: file,
                keys,
                posting_count,
                path_hash,
            },
        );
        self.file_ids
            .insert_unique(path_hash, id, |id| self.files[id].path_hash);
        self.epoch += 1;
    }

    pub fn remove(&mut self, path: &Path) {
        self.epoch += 1;
        self.remove_file(path);
    }

    fn remove_file(&mut self, path: &Path) {
        if let Some((id, file)) = self.take_indexed_file(path) {
            for key in file.keys {
                self.remove_postings(id, &key);
            }
        }
    }

    fn take_indexed_file(&mut self, path: &Path) -> Option<(u32, IndexedFile)> {
        let entry = self
            .file_ids
            .find_entry(POSTING_HASHER.hash_one(path), |id| {
                self.files[id].data.path == path
            })
            .ok()?;
        let (id, _) = entry.remove();
        Some((id, self.files.remove(&id).expect("indexed file ID")))
    }

    fn remove_postings(&mut self, id: u32, key: &PostingKey) {
        self.rewind_cleanup(key);
        let Some(mut entry) = self.keys.existing(key) else {
            return;
        };
        let postings = &mut entry.get_mut().postings;
        postings.retain(|location| location.file != id);
        if !postings.is_empty() {
            return;
        }
        entry.remove();
    }

    /// A replacement or removal can shift offsets. A plain append preserves
    /// them, as does a change to another key.
    fn rewind_cleanup(&mut self, key: &PostingKey) -> bool {
        if let Some(cleanup) = self
            .retired
            .front_mut()
            .and_then(|file| file.current.as_mut())
            && std::ptr::eq(cleanup.key.as_ref(), key)
        {
            cleanup.visited = 0;
            cleanup.kept = 0;
            true
        } else {
            false
        }
    }

    /// Indexes pending files until `budget` is spent, returning how many ran.
    pub fn index_batch(&mut self, budget: Duration, config: &Config) -> usize {
        let started = std::time::Instant::now();
        let mut count = 0;
        while let Some((path, vendor)) = self.pending.pop_front() {
            if started.elapsed() >= budget || count >= 64 {
                self.pending.push_front((path, vendor));
                break;
            }
            if self.is_indexed(&path) {
                continue;
            }
            if let Some(file) = PreparedFile::read(path, vendor, config) {
                self.insert_prepared(file);
                count += 1;
            }
        }
        count
    }

    fn postings<'a>(&'a self, key: &Key) -> impl Iterator<Item = &'a Posting> + use<'a> {
        // Usually at most one file is invisible. Closing buffers can queue
        // multiple removals, in which case only live file IDs are visible.
        // The checked file ID increment leaves MAX available as a sentinel.
        let unpublished = self.staged.as_ref().map_or_else(
            || self.retired.front().map_or(u32::MAX, |file| file.id),
            |file| file.id,
        );
        let several_unpublished = self.retired.len() + usize::from(self.staged.is_some()) > 1;
        self.keys
            .get(key)
            .into_iter()
            .flatten()
            .filter(move |posting| {
                if several_unpublished {
                    self.files.contains_key(&posting.file)
                } else {
                    posting.file != unpublished
                }
            })
    }

    fn locations(&self, key: &Key) -> Vec<DeclLocation> {
        self.entries(key)
            .map(|(file, index)| DeclLocation {
                path: file.path.clone(),
                index,
            })
            .collect()
    }

    fn entries<'a>(&'a self, key: &Key) -> impl Iterator<Item = (&'a FileIndex, usize)> + use<'a> {
        self.postings(key)
            .map(|posting| (&self.files[&posting.file].data, posting.index as usize))
    }

    pub(crate) fn has_return_overrides(&self) -> bool {
        self.keys.may_have_return_overrides
    }

    pub(crate) fn return_override(
        &self,
        owner: Option<&str>,
        name: &str,
    ) -> Option<&super::metadata::ReturnOverride> {
        if !self.keys.may_have_return_overrides {
            return None;
        }
        let target = owner.map_or_else(
            || name.to_lowercase(),
            |owner| format!("{owner}::{name}").to_lowercase(),
        );
        let key = Key::ReturnOverride(target.into());
        let mut rules = self.entries(&key).map(|(file, index)| {
            &file
                .metadata
                .as_ref()
                .expect("metadata posting")
                .return_overrides[index]
        });
        let rule = rules.next()?;
        rules.all(|other| other == rule).then_some(rule)
    }

    pub(crate) fn exit_points(
        &self,
        target: &str,
    ) -> impl Iterator<Item = &super::metadata::ExitPoint> {
        self.keys
            .may_have_exit_points
            .then(|| Key::ExitPoint(target.to_lowercase().into()))
            .into_iter()
            .flat_map(|key| self.entries(&key))
            .map(|(file, ordinal)| {
                &file
                    .metadata
                    .as_ref()
                    .expect("metadata posting")
                    .exit_points[ordinal]
            })
    }

    pub(crate) fn has_expected_arguments(&self) -> bool {
        self.keys.may_have_expected_arguments
    }

    pub(crate) fn has_expected_return_values(&self) -> bool {
        self.keys.may_have_expected_return_values
    }

    pub(crate) fn expected_arguments(
        &self,
        target: &str,
        position: usize,
    ) -> impl Iterator<Item = &super::metadata::ArgumentValue> {
        self.entries(&Key::ExpectedArguments(Box::new((
            target.to_lowercase(),
            position,
        ))))
        .flat_map(|(file, index)| {
            &file
                .metadata
                .as_ref()
                .expect("metadata posting")
                .expected_arguments[index]
                .values
        })
        .flat_map(|value| self.expand_argument_set(value))
    }

    pub(crate) fn expected_return_values(
        &self,
        target: &str,
    ) -> impl Iterator<Item = &super::metadata::ArgumentValue> {
        self.entries(&Key::ExpectedReturnValues(target.to_lowercase().into()))
            .flat_map(|(file, index)| {
                &file
                    .metadata
                    .as_ref()
                    .expect("metadata posting")
                    .expected_return_values[index]
                    .values
            })
            .flat_map(|value| self.expand_argument_set(value))
    }

    fn expand_argument_set<'a>(
        &'a self,
        value: &'a super::metadata::ArgumentValue,
    ) -> impl Iterator<Item = &'a super::metadata::ArgumentValue> {
        use super::metadata::ArgumentValue;
        let (set, direct) = match value {
            ArgumentValue::Set(name) => (Some(name.as_ref()), None),
            value => (None, Some(value)),
        };
        direct
            .into_iter()
            .chain(set.into_iter().flat_map(|name| self.argument_set(name)))
    }

    fn argument_set(&self, name: &str) -> impl Iterator<Item = &super::metadata::ArgumentValue> {
        self.entries(&Key::ArgumentSet(name.into()))
            .flat_map(|(file, index)| {
                &file
                    .metadata
                    .as_ref()
                    .expect("metadata posting")
                    .argument_sets[index]
                    .values
            })
    }

    pub fn decl(&self, location: &DeclLocation) -> Option<&Decl> {
        self.file_for(location)?.decls.get(location.index)
    }

    pub fn heritage_at(&self, location: &DeclLocation) -> Option<&Heritage> {
        self.file_for(location)?.heritage.get(location.index)
    }

    /// The named reference at a location returned by [`Self::reference_locations`].
    pub fn name_ref_at(&self, location: &DeclLocation) -> Option<&NameRef> {
        self.file_for(location)?.name_refs.get(location.index)
    }

    /// The member reference at a location into a file's member-reference list.
    pub fn member_ref_at(&self, location: &DeclLocation) -> Option<&MemberRef> {
        self.file_for(location)?.member_refs.get(location.index)
    }

    pub fn file_for(&self, location: &DeclLocation) -> Option<&FileIndex> {
        self.file(&location.path)
    }

    pub(crate) fn documented_properties(
        &self,
        owner: &str,
    ) -> Option<(&FileIndex, &Decl, &NsContext, &[DocumentedProperty])> {
        let (file, decl, ctx, members) = self.documented_members(owner)?;
        (!members.properties.is_empty()).then_some((file, decl, ctx, &members.properties))
    }

    pub(crate) fn documented_methods(
        &self,
        owner: &str,
    ) -> Option<(&FileIndex, &Decl, &NsContext, &[DocumentedMethod])> {
        let (file, decl, ctx, members) = self.documented_members(owner)?;
        (!members.methods.is_empty()).then_some((file, decl, ctx, &members.methods))
    }

    fn documented_members(
        &self,
        owner: &str,
    ) -> Option<(&FileIndex, &Decl, &NsContext, &DocumentedMembers)> {
        let locations = self.class_decls(owner);
        let [location] = locations.as_slice() else {
            return None;
        };
        let file = self.file_for(location)?;
        let decl = file.decls.get(location.index)?;
        let member_index = file
            .documented_members
            .binary_search_by_key(&location.index, |(index, _)| *index)
            .ok()?;
        Some((
            file,
            decl,
            file.contexts.get(decl.ctx as usize)?,
            &file.documented_members[member_index].1,
        ))
    }

    /// Resolve literal aliases against the live index. Conflicting aliases,
    /// missing targets, shadowed calls and cycles leave the written name intact.
    pub(crate) fn canonical_class<'a>(&'a self, written: &'a str) -> &'a str {
        if !self.keys.may_have_aliases {
            return written;
        }
        let mut name = written;
        for _ in 0..32 {
            let key = name.to_lowercase();
            let mut aliases = self.entries(&Key::ClassAlias(key.clone().into()));
            let Some((file, ordinal)) = aliases.next() else {
                if name != written
                    && (self.builtins.class(name).is_some()
                        || self.postings(&Key::Class(key.into())).next().is_some())
                {
                    return name;
                }
                return written;
            };
            // A named declaration already occupies the alias name.
            if self.builtins.class(name).is_some()
                || self.postings(&Key::Class(key.into())).next().is_some()
            {
                return name;
            }
            let alias = &file.class_aliases[ordinal];
            if aliases.next().is_some()
                || alias
                    .shadow
                    .as_deref()
                    .is_some_and(|shadow| self.has_named_declaration(RefKind::Function, shadow))
            {
                return written;
            }
            name = &alias.target;
        }
        written
    }

    pub fn class_decls(&self, fqn: &str) -> Vec<DeclLocation> {
        self.locations(&Key::Class(self.canonical_class(fqn).to_lowercase().into()))
    }

    pub(crate) fn class_entries<'a>(
        &'a self,
        fqn: &str,
    ) -> impl Iterator<Item = (&'a FileIndex, usize)> + use<'a> {
        self.entries(&Key::Class(self.canonical_class(fqn).to_lowercase().into()))
    }

    /// Enumerates an owner's members from the files declaring it. Several
    /// declarations of the same class in one file share a single scan.
    pub(crate) fn declared_member_entries<'a>(
        &'a self,
        owner: &'a str,
    ) -> impl Iterator<Item = (&'a Path, usize, &'a Decl)> {
        let owner = self.canonical_class(owner).to_lowercase();
        self.postings(&Key::Class(owner.clone().into()))
            .map(|posting| posting.file)
            .scan(None, |previous, file| {
                let duplicate = previous.replace(file) == Some(file);
                Some((!duplicate).then_some(file))
            })
            .flatten()
            .flat_map(|file| {
                let file = &self.files[&file].data;
                file.decls
                    .iter()
                    .enumerate()
                    .map(|(index, decl)| (file.path.as_path(), index, decl))
            })
            .filter(move |(_, _, decl)| decl.container.as_deref() == Some(owner.as_str()))
    }

    pub fn function_decls(&self, fqn: &str) -> Vec<DeclLocation> {
        self.locations(&Key::Function(fqn.to_lowercase().into()))
    }

    pub fn constant_decls(&self, fqn: &str) -> Vec<DeclLocation> {
        self.locations(&Key::Constant(super::resolve::constant_key(fqn).into()))
    }

    pub(crate) fn has_named_declaration(&self, kind: RefKind, fqn: &str) -> bool {
        let key = match kind {
            RefKind::Class => {
                let canonical = self.canonical_class(fqn);
                if canonical != fqn && self.builtins.class(canonical).is_some() {
                    return true;
                }
                Key::Class(canonical.to_lowercase().into())
            }
            RefKind::Function => Key::Function(fqn.to_lowercase().into()),
            RefKind::Const => Key::Constant(super::resolve::constant_key(fqn).into()),
        };
        self.postings(&key).next().is_some()
    }

    /// Members declared directly on `class` (lowercase FQN).
    pub fn member_decls(&self, class: &str, kind: MemberKind, name: &str) -> Vec<DeclLocation> {
        self.locations(&member_key(self.canonical_class(class), kind, name))
    }

    pub(crate) fn member_entries<'a>(
        &'a self,
        class: &str,
        kind: MemberKind,
        name: &str,
    ) -> impl Iterator<Item = (&'a FileIndex, usize)> + use<'a> {
        self.entries(&member_key(self.canonical_class(class), kind, name))
    }

    pub(super) fn global_constant(
        &self,
        candidates: &[String],
    ) -> Option<super::constant_values::Binding<'_>> {
        use super::constant_values::Binding;
        for candidate in candidates {
            let declared = self.constant_decls(candidate);
            let mut defined = self
                .entries(&Key::DefinedConstant(
                    super::resolve::constant_key(candidate).into(),
                ))
                .map(|(file, index)| (file, &file.defined_constants[index]))
                .filter(|(_, constant)| {
                    constant
                        .shadow
                        .as_deref()
                        .is_none_or(|shadow| !self.has_named_declaration(RefKind::Function, shadow))
                });
            match (declared.as_slice(), defined.next()) {
                ([location], None) => return Some(Binding::Declaration(location.clone())),
                ([], Some((file, constant))) if defined.next().is_none() => {
                    return constant
                        .value
                        .clone()
                        .map(|value| Binding::Literal(value, file));
                }
                ([], None) if self.builtins.constant(candidate).is_none() => {}
                _ => return None,
            }
        }
        None
    }

    pub(crate) fn constant_literal(
        &self,
        location: &DeclLocation,
    ) -> Option<types::ConstantLiteral> {
        let file = self.file_for(location)?;
        let index = file
            .literal_constants
            .binary_search_by_key(&location.index, |(decl, _)| *decl)
            .ok()?;
        Some(file.literal_constants[index].1.clone())
    }

    /// References whose namespace resolution can produce this FQN.
    pub fn reference_locations(&self, kind: RefKind, name: &str) -> Vec<DeclLocation> {
        self.locations(&Key::Ref(kind, ref_name_key(kind, name).into()))
    }

    /// Borrow the indexed files so a search only copies paths for actual hits.
    pub(crate) fn reference_entries(
        &self,
        kind: ReferenceKind,
        name: &str,
    ) -> impl Iterator<Item = (&FileIndex, usize)> {
        let key = match kind {
            ReferenceKind::Named(kind) => Key::Ref(kind, ref_name_key(kind, name).into()),
            ReferenceKind::Member(kind) => Key::MemberRef(kind, member_ref_name(kind, name).into()),
        };
        self.postings(&key)
            .map(|posting| (&self.files[&posting.file].data, posting.index as usize))
    }

    pub(crate) fn callers(
        &self,
        kind: DeclKind,
        name: &str,
    ) -> impl Iterator<Item = (&FileIndex, IndexedCall<'_>)> {
        let key = match kind {
            DeclKind::Function => Some(Key::FunctionCaller(name.to_ascii_lowercase().into())),
            DeclKind::Method => Some(Key::MethodCaller(name.to_ascii_lowercase().into())),
            _ => None,
        };
        key.into_iter()
            .flat_map(|key| self.postings(&key))
            .map(|posting| {
                let file = &self.files[&posting.file].data;
                (file, file.calls[posting.index as usize].resolve(file))
            })
    }

    pub(crate) fn deferred_callers(&self) -> impl Iterator<Item = (&FileIndex, IndexedCall<'_>)> {
        self.deferred_call_ids()
            .filter_map(|id| self.call_by_id(id))
    }

    pub(crate) fn deferred_call_ids(&self) -> impl Iterator<Item = IndexedCallId> + use<'_> {
        self.postings(&Key::DeferredCaller)
            .copied()
            .map(IndexedCallId)
    }

    pub(crate) fn call_by_id(&self, id: IndexedCallId) -> Option<(&FileIndex, IndexedCall<'_>)> {
        let file = &self.files.get(&id.0.file)?.data;
        let call = file.calls.get(id.0.index as usize)?;
        Some((file, call.resolve(file)))
    }

    pub(crate) fn aliases_of_method_name<'a>(
        &'a self,
        name: &'a str,
    ) -> impl Iterator<Item = &'a str> {
        // These are candidates only. A caller still needs to resolve to the
        // requested declaration after trait composition and inheritance.
        let key = Key::TraitAliasSource(name.to_ascii_lowercase().into());
        self.entries(&key).flat_map(move |(file, ordinal)| {
            let owner = file.decls[ordinal].fqn.to_lowercase();
            file.trait_method_rules
                .get(&owner)
                .into_iter()
                .flatten()
                .filter_map(move |rule| match rule {
                    super::TraitMethodRule::Alias(alias)
                        if alias.method.eq_ignore_ascii_case(name) =>
                    {
                        Some(alias.name.as_str())
                    }
                    _ => None,
                })
        })
    }

    pub fn subclass_locations(&self, parent: &str) -> Vec<DeclLocation> {
        let parent = self.canonical_class(parent).to_lowercase();
        let mut locations = self.locations(&Key::Subclass(parent.clone().into()));
        if self.keys.may_have_aliases {
            let mut seen = HashSet::from([parent.clone()]);
            let mut pending = VecDeque::from([parent.clone()]);
            while let Some(name) = pending.pop_front() {
                for (file, ordinal) in self.entries(&Key::ClassAliasTarget(name.into())) {
                    let alias = &file.class_aliases[ordinal].name;
                    if self.canonical_class(alias).eq_ignore_ascii_case(&parent)
                        && seen.insert(alias.clone())
                    {
                        locations.extend(self.locations(&Key::Subclass(alias.clone().into())));
                        pending.push_back(alias.clone());
                    }
                }
            }
        }
        locations
    }

    /// Direct parents (extends and implements), resolved lowercase FQNs.
    pub fn parents(&self, class_lower: &str) -> Vec<String> {
        let mut parents: Vec<String> = self
            .direct_heritage(class_lower)
            .filter(|edge| matches!(edge.kind, HeritageKind::Extends | HeritageKind::Implements))
            .map(|edge| self.canonical_class(&edge.parent).to_lowercase())
            .collect();
        if let Some(builtin) = self.builtins.class(self.canonical_class(class_lower)) {
            for parent in builtin.extends.iter().chain(builtin.implements.iter()) {
                parents.push((*parent).to_owned());
            }
        }
        parents.sort();
        parents.dedup();
        parents
    }

    /// Every ancestor, nearest first.
    pub fn ancestors(&self, class_lower: &str) -> Vec<String> {
        let mut result: Vec<String> = Vec::new();
        let mut queue: VecDeque<String> = VecDeque::from([class_lower.to_owned()]);
        while let Some(current) = queue.pop_front() {
            for parent in self.parents(&current) {
                if parent != class_lower && !result.contains(&parent) {
                    result.push(parent.clone());
                    queue.push_back(parent);
                }
            }
        }
        result
    }

    /// Traits used by a class, resolved lowercase FQNs.
    pub fn traits(&self, class_lower: &str) -> Vec<String> {
        self.direct_heritage(class_lower)
            .filter(|edge| edge.kind == HeritageKind::UsesTrait)
            .map(|edge| self.canonical_class(&edge.parent).to_lowercase())
            .collect()
    }

    pub(crate) fn trait_method_rules(&self, class: &str) -> &[super::TraitMethodRule] {
        let class = self.canonical_class(class).to_lowercase();
        self.class_entries(&class)
            .next()
            .and_then(|(file, _)| file.trait_method_rules.get(&class))
            .map_or(&[], Vec::as_slice)
    }

    pub(crate) fn class_parent(&self, class: &str) -> Option<String> {
        self.direct_heritage(class)
            .find(|edge| edge.kind == HeritageKind::Extends)
            .map(|edge| self.canonical_class(&edge.parent).to_lowercase())
            .or_else(|| {
                self.builtins
                    .class(self.canonical_class(class))?
                    .extends
                    .first()
                    .map(|parent| (*parent).to_owned())
            })
    }

    fn direct_heritage(&self, class: &str) -> impl Iterator<Item = &Heritage> {
        self.entries(&Key::Parent(
            self.canonical_class(class).to_lowercase().into(),
        ))
        .map(|(file, index)| &file.heritage[index])
    }

    /// Real members take precedence over PHPDoc delegation. Mixins expand
    /// their own ancestors and traits, with cycle detection across both graphs.
    pub fn member_hierarchy(&self, class: &str) -> Vec<String> {
        types::member_sources(self, &TypeRef::Class(class.to_owned()))
            .into_iter()
            .map(|(owner, _)| owner)
            .collect()
    }

    pub fn declared_member_hierarchy(&self, class: &str) -> Vec<String> {
        let mut ordered = Vec::new();
        self.add_member_sources(
            self.canonical_class(class).to_lowercase(),
            &mut ordered,
            &mut HashSet::new(),
        );
        ordered
    }

    fn add_member_sources(
        &self,
        class: String,
        ordered: &mut Vec<String>,
        seen: &mut HashSet<String>,
    ) {
        let mut sources = VecDeque::from([class.clone()]);
        sources.extend(self.ancestors(&class));
        let mut interfaces = Vec::new();
        while let Some(owner) = sources.pop_front() {
            if seen.insert(owner.clone()) {
                sources.extend(self.traits(&owner));
                if self
                    .class_entries(&owner)
                    .any(|(file, index)| file.decls[index].kind == DeclKind::Interface)
                {
                    interfaces.push(owner);
                } else {
                    ordered.push(owner);
                }
            }
        }
        // Interface signatures are fallbacks when a class or trait provides
        // the method. The implementation may carry more precise PHPDoc.
        ordered.extend(interfaces);
    }

    /// Class name for hover, preferring the declared spelling.
    pub fn class_display_name(&self, class_lower: &str) -> Option<String> {
        if let Some(location) = self.class_decls(class_lower).first()
            && let Some(decl) = self.decl(location)
        {
            return Some(decl.fqn.clone());
        }
        self.builtins
            .class(self.canonical_class(class_lower))
            .map(|class| class.fqn.to_owned())
    }
}

impl Default for WorkspaceIndex {
    fn default() -> Self {
        Self::new()
    }
}

fn decl_key(decl: &Decl) -> Key {
    match decl.kind {
        DeclKind::Class | DeclKind::Interface | DeclKind::Trait | DeclKind::Enum => {
            Key::Class(decl.fqn.to_lowercase().into())
        }
        DeclKind::Function => Key::Function(decl.fqn.to_lowercase().into()),
        DeclKind::Constant => Key::Constant(super::resolve::constant_key(&decl.fqn).into()),
        DeclKind::Method => Key::Member(
            format!(
                "method:{}::{}",
                decl.container.clone().unwrap_or_default(),
                decl.name.to_lowercase()
            )
            .into(),
        ),
        DeclKind::Property => Key::Member(
            format!(
                "property:{}::{}",
                decl.container.clone().unwrap_or_default(),
                decl.name
            )
            .into(),
        ),
        DeclKind::ClassConst | DeclKind::EnumCase => Key::Member(
            format!(
                "const:{}::{}",
                decl.container.clone().unwrap_or_default(),
                decl.name
            )
            .into(),
        ),
    }
}

fn ref_name_key(kind: RefKind, name: &str) -> String {
    if kind == RefKind::Const {
        super::resolve::constant_key(name)
    } else {
        name.to_ascii_lowercase()
    }
}

fn member_ref_name(kind: MemberKind, name: &str) -> String {
    if kind == MemberKind::Method {
        name.to_ascii_lowercase()
    } else {
        name.to_owned()
    }
}

pub fn is_php_file(path: &Path, extensions: &[String]) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extensions.iter().any(|known| known == extension))
}

fn is_drupal_source(path: &Path) -> bool {
    path.extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|extension| crate::config::DRUPAL_EXTENSIONS.contains(&extension))
}

fn contains_php_tag(source: &[u8], short_open_tag: bool) -> bool {
    // These suffixes also occur in other ecosystems. A short tag is meaningful
    // at the start of a script, while long and echo tags can appear in templates.
    let header = source.strip_prefix(b"\xef\xbb\xbf").unwrap_or(source);
    let header = header.trim_ascii_start();
    let allow_short = short_open_tag && header.starts_with(b"<?") && !header.starts_with(b"<?xml");
    php_lexer::Lexer::new(source)
        .with_short_tags(allow_short)
        .any(|token| {
            matches!(
                token.kind,
                php_lexer::TokenKind::OpenTag | php_lexer::TokenKind::OpenTagWithEcho
            )
        })
}

/// Walks `root` honouring `.gitignore` and the configured exclusions.
/// Returns `(path, vendor)` pairs and whether the file cap was hit.
pub(crate) fn collect_files(root: &Path, config: &Config) -> (Vec<(PathBuf, bool)>, bool) {
    collect_files_with_workers(root, config, 1)
}

pub(crate) fn collect_files_with_workers(
    root: &Path,
    config: &Config,
    workers: usize,
) -> (Vec<(PathBuf, bool)>, bool) {
    let exclude = config.exclude.clone();
    let mut walker = ignore::WalkBuilder::new(root);
    walker
        .hidden(false)
        .follow_links(false)
        .filter_entry(move |entry| {
            let name = entry.file_name().to_string_lossy();
            // `vendor/` is usually gitignored; it gets its own walk below.
            !exclude.iter().any(|excluded| name == excluded.as_str())
                && !(name == "vendor" && entry.file_type().is_some_and(|t| t.is_dir()))
        });
    let (mut files, mut truncated) =
        walk_files(&mut walker, config, config.max_index_files, workers);
    let vendor = root.join("vendor");
    if config.index_vendor && !truncated && vendor.is_dir() {
        let (dependencies, overflowed) = walk_vendor(
            &vendor,
            config,
            config.max_index_files - files.len(),
            workers > 1,
        );
        files.extend(dependencies);
        truncated = overflowed;
    }
    (files, truncated)
}

fn walk_vendor(
    vendor: &Path,
    config: &Config,
    limit: usize,
    sort: bool,
) -> (Vec<(PathBuf, bool)>, bool) {
    // Vendor has no ignore rules. Use the underlying walker directly so
    // directories do not require ignore state and open handles stay bounded.
    let mut files = Vec::new();
    for entry in walkdir::WalkDir::new(vendor).into_iter().flatten() {
        if files.len() >= limit {
            return (
                files.into_iter().map(|(_, path)| (path, true)).collect(),
                true,
            );
        }
        if entry.file_type().is_file() && is_php_file(entry.path(), &config.extensions) {
            files.push((entry.depth(), entry.into_path()));
        }
    }
    if sort && files.len() < limit {
        files.sort_unstable_by(|(left_depth, left), (right_depth, right)| {
            left_depth
                .cmp(right_depth)
                .then_with(|| left.as_os_str().cmp(right.as_os_str()))
        });
    }
    (
        files.into_iter().map(|(_, path)| (path, true)).collect(),
        false,
    )
}

// A worker contributes its discovered paths once, after visiting its
// directories. Only the file-limit counter is shared during traversal.
struct DiscoveredFiles<'a> {
    paths: Vec<(usize, (PathBuf, bool))>,
    result: &'a Mutex<Vec<(usize, (PathBuf, bool))>>,
}

impl Drop for DiscoveredFiles<'_> {
    fn drop(&mut self) {
        self.result
            .lock()
            .expect("workspace discovery")
            .append(&mut self.paths);
    }
}

fn walk_files(
    walker: &mut ignore::WalkBuilder,
    config: &Config,
    limit: usize,
    workers: usize,
) -> (Vec<(PathBuf, bool)>, bool) {
    let accepts = |entry: &ignore::DirEntry| {
        entry.file_type().is_some_and(|kind| kind.is_file())
            && is_php_file(entry.path(), &config.extensions)
    };
    let path = |entry: ignore::DirEntry| {
        let entry = entry.into_path();
        let vendor = is_vendor(&entry);
        (entry, vendor)
    };
    if workers > 1 && limit > 0 {
        use ignore::WalkState::{Continue, Quit};
        let files = Mutex::new(Vec::new());
        let count = AtomicUsize::new(0);
        walker.threads(workers).build_parallel().run(|| {
            let mut discovered = DiscoveredFiles {
                paths: Vec::new(),
                result: &files,
            };
            let count = &count;
            let accepts = &accepts;
            Box::new(move |entry| {
                if let Ok(entry) = entry
                    && accepts(&entry)
                {
                    let slot = count.fetch_add(1, Ordering::Relaxed);
                    if slot < limit {
                        discovered.paths.push((entry.depth(), path(entry)));
                    }
                    if slot >= limit - 1 {
                        return Quit;
                    }
                }
                Continue
            })
        });
        let mut files = files.into_inner().expect("workspace discovery");
        if files.len() < limit {
            // Prefer shallow declarations to nested assets and fixtures,
            // with a stable tie-break independent of walker scheduling.
            files.sort_unstable_by(|(left_depth, (left, _)), (right_depth, (right, _))| {
                left_depth
                    .cmp(right_depth)
                    .then_with(|| left.as_os_str().cmp(right.as_os_str()))
            });
            return (files.into_iter().map(|(_, file)| file).collect(), false);
        }
        // When the cap is reached, keep the same subset and warning as the
        // ordered walk. Parallel visitation has no stable cutoff.
    }
    let mut files = Vec::new();
    for entry in walker.build().flatten() {
        if files.len() >= limit {
            return (files, true);
        }
        if accepts(&entry) {
            files.push(path(entry));
        }
    }
    (files, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[cfg(unix)]
    #[test]
    fn cache_scan_open_checks_the_resolved_file_and_its_size() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("target.php");
        let linked = directory.path().join("entry.php");
        let text = b"<?php class Source {}";
        std::fs::write(&source, text).unwrap();
        std::os::unix::fs::symlink(&source, &linked).unwrap();
        let limit = text.len() as u64;
        for path in [&source, &linked] {
            let (mut file, metadata) = open_index_source(path, limit, true).unwrap();
            let mut actual = Vec::new();
            file.read_to_end(&mut actual).unwrap();
            assert_eq!(actual, text);
            assert_eq!(metadata.len(), limit);
            assert!(open_index_source(path, limit - 1, true).is_none());
        }
        std::fs::remove_file(&source).unwrap();
        assert!(open_index_source(&linked, limit, true).is_none());
        std::fs::create_dir(&source).unwrap();
        assert!(open_index_source(&source, limit, true).is_none());
        assert!(open_index_source(&linked, limit, true).is_none());
    }

    #[test]
    fn declaration_ranges_round_trip_relative_and_full_positions() {
        let range = |a, b, c, d| Range::new(Position::new(a, b), Position::new(c, d));
        let values = [
            (range(20, 18, 20, 24), Some(range(19, 4, 32, 5))),
            (range(0, 0, 0, 0), None),
            (
                range(70_000, 4, 70_000, 9),
                Some(range(70_000, 0, 70_002, 1)),
            ),
            (range(300, 20, 300, 24), Some(range(45, 1, 555, 2))),
            (range(100, 0, 100, 1), Some(range(99, 70_000, 101, 70_001))),
            (range(4, 20, 5, 2), Some(range(4, 5, 600, 1))),
            (range(25, 300, 25, 5), Some(range(26, 0, 27, 0))),
        ];
        let packed = DeclarationRanges::new(values.into_iter());
        for (index, (selection, body)) in values.into_iter().enumerate() {
            assert_eq!(packed.selection(index), Some(selection));
            assert_eq!(packed.body(index), body);
        }
        assert!(packed.selection(values.len()).is_none());
        assert!(packed.body(values.len()).is_none());
        assert_eq!(packed.wide.len(), 6);
        assert_eq!(std::mem::size_of::<[PackedRange; 2]>(), 12);
    }

    #[test]
    fn reference_ranges_round_trip_wide_and_multiline_positions() {
        let values = [
            Range::new(Position::new(4, 9), Position::new(4, 11)),
            Range::new(Position::new(65535, 1), Position::new(65535, 3)),
            Range::new(Position::new(2, 65534), Position::new(2, 65536)),
            Range::new(Position::new(7, 12), Position::new(8, 3)),
            Range::new(Position::new(65534, 65533), Position::new(65534, 65535)),
        ];
        let packed = ReferenceRanges::new(values.into_iter());
        assert_eq!(packed.wide.len(), 3);
        for (index, range) in values.into_iter().enumerate() {
            assert_eq!(packed.get(index), Some(range));
        }
        assert_eq!(packed.get(values.len()), None);
    }

    fn index_source(index: &mut WorkspaceIndex, name: &str, source: &str) {
        let analysis = super::super::analyze(source.as_bytes(), true);
        index.index_file(
            PathBuf::from(name),
            false,
            source.len() as u64,
            None,
            analysis,
        );
    }

    #[test]
    fn orders_nested_calls_by_owner_before_building_postings() {
        let mut index = WorkspaceIndex::new();
        let source = r"<?php
namespace App;
use function Vendor\work as fetch;
function outer() {
    fetch();
    function inner() { fetch(); }
    fetch();
    $callable = fetch(...);
    $callable();
}";
        index_source(&mut index, "nested.php", source);
        let file = index.file(Path::new("nested.php")).unwrap();
        let ordinal = |name| {
            file.decls
                .iter()
                .position(|decl| decl.name == name)
                .unwrap()
        };
        let outer = ordinal("outer");
        let inner = ordinal("inner");
        assert_eq!(
            file.calls_in(outer)
                .map(|call| match call.receiver {
                    CallReceiver::Function(reference) => {
                        let context = &file.contexts[reference.ctx as usize];
                        assert_eq!(
                            context.function_candidates(&reference.name),
                            ["Vendor\\work"]
                        );
                        "fetch"
                    }
                    CallReceiver::FunctionCallable(name) => {
                        assert_eq!(name, "Vendor\\work");
                        "$callable"
                    }
                    _ => panic!("unexpected receiver"),
                })
                .collect::<Vec<_>>(),
            ["fetch", "fetch", "$callable"]
        );
        assert_eq!(file.calls_in(inner).count(), 1);
        assert_eq!(
            index
                .callers(DeclKind::Function, "Vendor\\work")
                .map(|(_, call)| {
                    (
                        call.enclosing as usize,
                        &source[call.span.start as usize..call.span.end as usize],
                    )
                })
                .collect::<Vec<_>>(),
            [
                (outer, "fetch"),
                (outer, "fetch"),
                (outer, "$callable"),
                (inner, "fetch")
            ]
        );
    }

    #[test]
    fn successive_document_versions_share_only_their_own_records() {
        let mut index = WorkspaceIndex::new();
        let path = PathBuf::from("editor.php");
        let initial = super::super::analyze_open(b"<?php function before() {}", false);
        let updated = super::super::analyze_open(b"<?php function after() {}", false);
        index.index_file(path.clone(), false, 0, None, &initial);
        assert!(std::ptr::eq(&*initial, &**index.file(&path).unwrap()));
        let old_locations = index.function_decls("before");
        assert_eq!(old_locations.len(), 1);

        index.index_file(path.clone(), false, 0, None, &updated);
        assert!(std::ptr::eq(&*updated, &**index.file(&path).unwrap()));
        assert_eq!(initial.decls[0].name, "before");
        assert!(index.function_decls("before").is_empty());
        assert_eq!(index.function_decls("after").len(), 1);
    }

    #[test]
    fn finds_declarations_and_references() {
        let mut index = WorkspaceIndex::new();
        index_source(
            &mut index,
            "a.php",
            "<?php\nnamespace App;\nuse Vendor\\Lib\\Base;\nclass Service extends Base { public function run() {} }\n",
        );
        index_source(
            &mut index,
            "b.php",
            "<?php\nnamespace App;\nfunction go(Service $s) { $s->run(); }\n",
        );
        let classes = index.class_decls("app\\service");
        assert_eq!(classes.len(), 1);
        assert_eq!(index.decl(&classes[0]).unwrap().name, "Service");
        assert_eq!(index.parents("app\\service"), ["vendor\\lib\\base"]);
        assert_eq!(index.subclass_locations("vendor\\lib\\base").len(), 1);

        let references = index.reference_locations(RefKind::Class, "App\\Service");
        assert_eq!(references.len(), 1);
        assert_eq!(index.decl(&references[0]).unwrap().kind, DeclKind::Function);

        let methods = index.member_decls("app\\service", MemberKind::Method, "Run");
        assert_eq!(methods.len(), 1);
        let method = index.decl(&methods[0]).unwrap();
        assert_eq!(
            index
                .callers(method.kind, &method.name)
                .map(|(file, _)| file.path.as_path())
                .collect::<Vec<_>>(),
            [Path::new("b.php")]
        );
    }

    #[test]
    fn staged_postings_become_visible_together() {
        let mut index = WorkspaceIndex::new();
        index_source(&mut index, "old.php", "<?php class Shared {}");
        let path = PathBuf::from("staged.php");
        let source = b"<?php class Shared {} class Fresh {}";
        let prepared = PreparedFile::new(
            path.clone(),
            false,
            source.len() as u64,
            None,
            super::super::analyze(source, false),
        );
        let epoch = index.epoch();
        index.stage_prepared(prepared);

        while !index.advance_staged(1, false) {
            assert_eq!(index.epoch(), epoch);
            assert!(index.file(&path).is_none());
            assert_eq!(index.class_decls("Shared").len(), 1);
            assert!(!index.has_named_declaration(RefKind::Class, "Fresh"));
        }
        assert_eq!(index.epoch(), epoch + 1);
        assert!(index.file(&path).is_some());
        assert_eq!(index.class_decls("Shared").len(), 2);
        assert!(index.has_named_declaration(RefKind::Class, "Fresh"));
    }

    #[test]
    fn repeated_references_publish_in_slices_and_keep_file_order() {
        let mut index = WorkspaceIndex::new();
        let source = "<?php ".to_owned() + &"new Shared(); ".repeat(9);
        index.stage_prepared(PreparedFile::new(
            "staged.php".into(),
            false,
            source.len() as u64,
            None,
            super::super::analyze(source.as_bytes(), false),
        ));
        let key = Key::Ref(RefKind::Class, "shared".into());
        assert!(!index.advance_staged(4, false));
        assert_eq!(index.keys.get(&key).unwrap().len(), 4);
        assert!(
            index
                .reference_locations(RefKind::Class, "Shared")
                .is_empty()
        );

        index_source(&mut index, "open.php", "<?php new Shared();");
        assert!(!index.advance_staged(4, false));
        assert_eq!(index.keys.get(&key).unwrap().len(), 9);
        assert_eq!(index.reference_locations(RefKind::Class, "Shared").len(), 1);
        assert!(index.advance_staged(4, false));
        let references = index.reference_locations(RefKind::Class, "Shared");
        assert_eq!(references.len(), 10);
        assert!(
            references[..9]
                .iter()
                .all(|location| location.path == Path::new("staged.php"))
        );
        assert_eq!(references[9].path, Path::new("open.php"));

        index_source(&mut index, "staged.php", "<?php new Shared();");
        let references = index.reference_locations(RefKind::Class, "Shared");
        assert_eq!(references.len(), 2);
        assert_eq!(references[0].path, Path::new("open.php"));
        assert_eq!(references[1].path, Path::new("staged.php"));
    }

    #[test]
    fn retirement_slices_one_shared_key_and_survives_an_edit() {
        let mut index = WorkspaceIndex::new();
        index_source(
            &mut index,
            "retired.php",
            "<?php new Shared(); new Shared();",
        );
        let references = "<?php ".to_owned() + &"new Shared(); ".repeat(5);
        index_source(&mut index, "open.php", &references);
        index.stage_removal(Path::new("retired.php"));
        let expected = index.reference_locations(RefKind::Class, "Shared");
        assert_eq!(expected.len(), 5);
        assert!(
            expected
                .iter()
                .all(|reference| reference.path == Path::new("open.php"))
        );

        assert!(!index.advance_staged(4, false));
        let cleanup = index.retired.front().unwrap().current.as_ref().unwrap();
        assert_eq!((cleanup.visited, cleanup.kept), (4, 2));
        assert_eq!(
            index.reference_locations(RefKind::Class, "Shared"),
            expected
        );

        index_source(&mut index, "open.php", "<?php new Shared(); new Shared();");
        index_source(&mut index, "later.php", "<?php new Shared();");
        let expected = index.reference_locations(RefKind::Class, "Shared");
        assert_eq!(expected.len(), 3);
        assert_eq!(expected[0].path, Path::new("open.php"));
        assert_eq!(expected[1].path, Path::new("open.php"));
        assert_eq!(expected[2].path, Path::new("later.php"));
        while !index.advance_staged(2, false) {
            assert_eq!(
                index.reference_locations(RefKind::Class, "Shared"),
                expected
            );
        }
        assert_eq!(
            index.reference_locations(RefKind::Class, "Shared"),
            expected
        );
        let key = Key::Ref(RefKind::Class, "shared".into());
        assert_eq!(index.keys.get(&key).unwrap().len(), expected.len());
    }

    #[test]
    fn reindexing_replaces_old_keys() {
        let mut index = WorkspaceIndex::new();
        index_source(&mut index, "a.php", "<?php class One {}");
        index_source(&mut index, "b.php", "<?php class One {}");
        assert_eq!(index.class_decls("one").len(), 2);
        index_source(&mut index, "a.php", "<?php class Two {}");
        let remaining = index.class_decls("one");
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].path, Path::new("b.php"));
        index.remove(Path::new("b.php"));
        assert!(index.class_decls("one").is_empty());
        assert_eq!(index.class_decls("two").len(), 1);
    }

    #[test]
    fn anonymous_class_identity_is_file_scoped_and_hidden_from_workspace_symbols() {
        let source = b"<?php $object = new class { function localMethod(): int { return 1; } };";
        let mut index = WorkspaceIndex::new();
        let mut classes = Vec::new();
        let paths = [Path::new("/virtual/A.php"), Path::new("/virtual/a.php")];
        for path in paths {
            let analysis = super::super::analyze_at(
                path,
                source,
                super::super::AnalysisOptions::default_version(true),
            );
            let declaration = analysis
                .decls
                .iter()
                .find(|decl| super::super::is_anonymous_class(&decl.fqn))
                .unwrap();
            classes.push(declaration.fqn.clone());
            index.index_file(path.to_owned(), false, source.len() as u64, None, analysis);
        }
        assert_ne!(classes[0], classes[1]);
        for (path, class) in paths.into_iter().zip(&classes) {
            assert_eq!(
                index.member_decls(class, MemberKind::Method, "localMethod")[0].path,
                path
            );
            assert!(
                index
                    .file(path)
                    .unwrap()
                    .workspace_symbols()
                    .next()
                    .is_none()
            );
        }
        index.remove(paths[0]);
        assert!(index.class_decls(&classes[0]).is_empty());
        assert_eq!(index.class_decls(&classes[1])[0].path, paths[1]);
    }

    #[test]
    fn reindexing_reuses_postings_and_preserves_publication_order() {
        let mut index = WorkspaceIndex::new();
        let path = Path::new("a.php");
        let source = "<?php class Shared {} function unchanged() { probe(); probe(); }";
        index_source(&mut index, "a.php", source);
        index_source(&mut index, "b.php", "<?php class Shared {} probe();");
        let id = index.file_id(path).unwrap();
        let key = Key::Function("unchanged".into());
        let shared = Arc::clone(
            index.files[&id]
                .keys
                .iter()
                .find(|entry| entry.value == key)
                .unwrap(),
        );
        let epoch = index.epoch();

        index_source(
            &mut index,
            "a.php",
            "<?php class First {} class Shared {} function unchanged() { probe(); }",
        );

        assert_eq!(index.file_id(path), Some(id));
        assert_eq!(index.epoch(), epoch + 1);
        assert!(
            index.files[&id]
                .keys
                .iter()
                .any(|key| Arc::ptr_eq(key, &shared))
        );
        let classes = index.class_decls("Shared");
        assert_eq!(classes[0].path, Path::new("b.php"));
        assert_eq!(classes[1].path, path);
        assert_eq!(classes[1].index, 1);
        assert_eq!(index.decl(&classes[1]).unwrap().name, "Shared");
        assert_eq!(index.function_decls("unchanged")[0].index, 2);
        let references = index.reference_locations(RefKind::Function, "probe");
        assert_eq!(references.len(), 2);
        assert_eq!(references[0].path, Path::new("b.php"));
        assert_eq!(references[1].path, path);

        index.remove(path);
        assert!(index.function_decls("unchanged").is_empty());
        assert_eq!(index.class_decls("Shared").len(), 1);
        assert_eq!(
            index.reference_locations(RefKind::Function, "probe").len(),
            1
        );
    }

    #[test]
    fn declared_members_follow_owner_files_and_reindexing() {
        let mut index = WorkspaceIndex::new();
        index_source(
            &mut index,
            "a.php",
            "<?php class Service { function old() {} } class Service { function second() {} } class Other { function unrelated() {} }",
        );
        index_source(
            &mut index,
            "b.php",
            "<?php class Service { function third() {} }",
        );
        let names = |index: &WorkspaceIndex| {
            index
                .declared_member_entries("service")
                .map(|(_, _, decl)| decl.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&index), ["old", "second", "third"]);
        index_source(
            &mut index,
            "a.php",
            "<?php class Service { function updated() {} }",
        );
        assert_eq!(names(&index), ["third", "updated"]);
        index.remove(Path::new("b.php"));
        assert_eq!(names(&index), ["updated"]);
    }

    #[test]
    fn ancestors_follow_extends_and_interfaces() {
        let mut index = WorkspaceIndex::new();
        index_source(
            &mut index,
            "a.php",
            "<?php\nclass A {}\nclass B extends A {}\nclass C extends B {}\n",
        );
        let ancestors = index.ancestors("c");
        assert_eq!(ancestors, ["b", "a"]);
        assert!(
            index
                .parents("jsonexception")
                .contains(&"exception".to_owned())
        );
    }

    #[test]
    fn walker_respects_extensions_and_excludes() {
        let root = std::env::temp_dir().join(format!("php-analyzer-index-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("vendor/pkg")).unwrap();
        std::fs::create_dir_all(root.join("vend/x")).unwrap();
        std::fs::write(root.join(".gitignore"), "ignored.php\nvendor/\n").unwrap();
        std::fs::write(root.join("src/ignored.php"), "<?php").unwrap();
        std::fs::write(root.join("src/a.php"), "<?php").unwrap();
        std::fs::write(root.join("src/b.txt"), "x").unwrap();
        std::fs::write(root.join(".git/c.php"), "<?php").unwrap();
        std::fs::write(root.join("vendor/pkg/d.php"), "<?php").unwrap();
        std::fs::write(root.join("vendor/pkg/.gitignore"), ".*.php\n").unwrap();
        std::fs::write(root.join("vendor/pkg/.hidden.php"), "<?php").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("src/a.php"), root.join("vendor/pkg/link.php"))
            .unwrap();
        std::fs::write(root.join("vend/x/e.php"), "<?php").unwrap();
        let (files, truncated) = collect_files(&root, &Config::default());
        let paths: Vec<String> = files
            .iter()
            .map(|(path, _)| {
                path.strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert!(paths.contains(&"src/a.php".to_owned()));
        assert!(!paths.contains(&"src/b.txt".to_owned()));
        assert!(!paths.contains(&"src/ignored.php".to_owned()));
        assert!(!paths.iter().any(|path| path.starts_with(".git")));
        assert!(paths.contains(&"vendor/pkg/.hidden.php".to_owned()));
        assert!(!paths.contains(&"vendor/pkg/link.php".to_owned()));
        assert!(
            files
                .iter()
                .any(|(path, vendor)| *vendor && path.ends_with("d.php")),
            "collected: {paths:?}"
        );
        assert!(!truncated);
        let config = Config::default();
        let (parallel, truncated) = collect_files_with_workers(&root, &config, 4);
        assert!(!truncated);
        assert_eq!(
            files.into_iter().collect::<BTreeSet<_>>(),
            parallel.into_iter().collect()
        );
        for max_index_files in 0..=5 {
            let limited = Config {
                max_index_files,
                ..config.clone()
            };
            let (ordered, ordered_truncated) = collect_files(&root, &limited);
            let (parallel, parallel_truncated) = collect_files_with_workers(&root, &limited, 4);
            assert_eq!(ordered_truncated, parallel_truncated);
            assert_eq!(
                ordered.into_iter().collect::<BTreeSet<_>>(),
                parallel.into_iter().collect()
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn drupal_extensions_index_php_without_claiming_unrelated_files() {
        let directory = tempfile::tempdir().unwrap();
        let config = Config::default();
        let module = directory.path().join("catalog.module");
        let install = directory.path().join("catalog.install");
        let profile = directory.path().join("catalog.profile");
        let theme = directory.path().join("catalog.theme");
        let engine = directory.path().join("catalog.engine");
        for (path, source) in [
            (&module, "<?php\nfunction catalog_region_info() {}"),
            (
                &install,
                "\u{feff}<?PHP\nfunction catalog_update_10001() {}",
            ),
            (
                &profile,
                "#!/usr/bin/env php\n<?php function catalog_install() {}",
            ),
            (&theme, "[Desktop Entry]\nName=Catalog\n"),
            (&engine, "<?xml version=\"1.0\"?><engine />"),
        ] {
            std::fs::write(path, source).unwrap();
            assert!(is_php_file(path, &config.extensions));
        }
        for (path, name) in [
            (module, "catalog_region_info"),
            (install, "catalog_update_10001"),
            (profile, "catalog_install"),
        ] {
            let prepared = PreparedFile::read(path, false, &config).unwrap();
            assert_eq!(prepared.file.decls[0].name, name);
        }
        assert!(PreparedFile::read(theme, false, &config).is_none());
        assert!(PreparedFile::read(engine, false, &config).is_none());
    }
}

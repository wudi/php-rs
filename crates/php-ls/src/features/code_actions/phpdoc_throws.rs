//! Exception contracts for the Generate PHPDoc code action.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::Path;

use crate::analysis::index::{CallReceiver, FileIndex, IndexedCall};
use crate::analysis::methods::{MethodDeclaration, MethodLookup};
use crate::analysis::resolve::NsContext;
use crate::analysis::types::{self, CallbackResult, TypeRef};
use crate::analysis::{AnonymousConstructor, CallSite, CallTarget, docblock};
use crate::features::{references, util};
use crate::server::Server;

pub(super) fn escaping(server: &Server, path: &Path, declaration: usize) -> Vec<String> {
    let Some(file) = server.index.file(path) else {
        return Vec::new();
    };
    let mut graph = Exceptions {
        server,
        nodes: Vec::new(),
        declarations: HashMap::new(),
        current_files: HashMap::new(),
        current: 0,
        budget: 8192,
    };
    graph.add(file, declaration);
    while graph.current < graph.nodes.len() {
        server.check_cancelled();
        if server.is_cancelled() {
            return Vec::new();
        }
        graph.discover();
        graph.current += 1;
    }
    graph.propagate();
    graph.nodes[0]
        .classes
        .values()
        .map(|class| {
            let class = if crate::analysis::is_anonymous_class(class) {
                "Throwable"
            } else {
                class
            };
            format!("\\{class}")
        })
        .collect()
}

#[derive(Clone, Copy)]
struct Edge {
    caller: usize,
    offset: u32,
}

struct Node<'a> {
    file: &'a FileIndex,
    declaration: usize,
    callers: Vec<Edge>,
    classes: BTreeMap<String, String>,
}

struct Exceptions<'a> {
    server: &'a Server,
    nodes: Vec<Node<'a>>,
    declarations: HashMap<(&'a Path, usize), usize>,
    current_files: HashMap<&'a Path, bool>,
    current: usize,
    budget: usize,
}

impl<'a> Exceptions<'a> {
    fn add(&mut self, file: &'a FileIndex, declaration: usize) -> usize {
        *self
            .declarations
            .entry((&file.path, declaration))
            .or_insert_with(|| {
                let index = self.nodes.len();
                self.nodes.push(Node {
                    file,
                    declaration,
                    callers: Vec::new(),
                    classes: BTreeMap::new(),
                });
                index
            })
    }

    fn project(&mut self, file: &'a FileIndex, declaration: usize, offset: u32) {
        const MAX_DECLARATIONS: usize = 512;
        if self.nodes.len() >= MAX_DECLARATIONS
            && !self.declarations.contains_key(&(&file.path, declaration))
        {
            return;
        }
        let target = self.add(file, declaration);
        self.nodes[target].callers.push(Edge {
            caller: self.current,
            offset,
        });
    }

    fn discover(&mut self) {
        let (file, declaration) = {
            let node = &self.nodes[self.current];
            (node.file, node.declaration)
        };
        if !*self.current_files.entry(&file.path).or_insert_with(|| {
            self.server.analyses.contains_key(&file.path)
                || file.modified.is_none()
                || file.matches_disk()
        }) {
            return;
        }
        let Some(decl) = file.decls.get(declaration) else {
            return;
        };
        if self.contract(
            decl.doc.as_deref(),
            &file.contexts[decl.ctx as usize],
            decl.container.as_deref(),
            None,
        ) {
            return;
        }
        let first = file
            .throw_sites
            .partition_point(|site| site.function < declaration);
        for site in file.throw_sites[first..]
            .iter()
            .take_while(|site| site.function == declaration)
        {
            let ty = types::resolve_value(&self.server.index, &site.ty);
            self.record(&ty, Some(site.offset));
        }
        if let Some(analysis) = self.server.analyses.get(&file.path) {
            for call in analysis
                .calls
                .iter()
                .filter(|call| call.enclosing == Some(declaration))
            {
                if !self.spend() {
                    break;
                }
                self.call(call, &file.contexts, file);
            }
        } else {
            for call in file.calls_in(declaration) {
                if !self.spend() {
                    break;
                }
                self.indexed_call(file, call);
            }
        }
    }

    fn spend(&mut self) -> bool {
        let Some(left) = self.budget.checked_sub(1) else {
            return false;
        };
        self.budget = left;
        true
    }

    fn propagate(&mut self) {
        let mut budget = 250_000;
        // Each class visits each declaration at most once, even in recursive
        // components. Filters apply at the calling site, not in the callee.
        let mut pending: VecDeque<_> = self
            .nodes
            .iter()
            .enumerate()
            .flat_map(|(index, node)| {
                node.classes
                    .values()
                    .cloned()
                    .map(move |class| (index, class))
            })
            .collect();
        while let Some((index, class)) = pending.pop_front() {
            self.server.check_cancelled();
            if self.server.is_cancelled() {
                return;
            }
            for i in 0..self.nodes[index].callers.len() {
                if budget == 0 {
                    return;
                }
                budget -= 1;
                let Edge { caller, offset } = self.nodes[index].callers[i];
                if self.record_class(caller, &class, Some(offset)) {
                    pending.push_back((caller, class.clone()));
                }
            }
        }
    }

    fn record_class(&mut self, index: usize, class: &str, offset: Option<u32>) -> bool {
        let node = &mut self.nodes[index];
        let handlers = &node.file.try_handlers;
        let first = handlers.partition_point(|handler| handler.function < node.declaration);
        if let Some(offset) = offset
            && handlers[first..]
                .iter()
                .take_while(|handler| handler.function == node.declaration)
                .any(|handler| {
                    handler.span.start <= offset
                        && offset < handler.span.end
                        && (handler.suppresses
                            || handler
                                .catches
                                .iter()
                                .any(|caught| types::class_is_a(&self.server.index, class, caught)))
                })
        {
            return false;
        }
        let class = self.server.index.canonical_class(class);
        if let std::collections::btree_map::Entry::Vacant(entry) =
            node.classes.entry(class.to_lowercase())
        {
            entry.insert(class.to_owned());
            return true;
        }
        false
    }

    fn record(&mut self, ty: &TypeRef, offset: Option<u32>) {
        for alternative in ty.alternatives() {
            let alternative = match alternative {
                TypeRef::Generic(base, _) => base,
                other => other,
            };
            if let TypeRef::Class(class) = alternative {
                self.record_class(self.current, class, offset);
            }
        }
    }

    fn indexed_call(&mut self, file: &'a FileIndex, call: IndexedCall<'_>) {
        let offset = call.span.start;
        let class = file.decls[call.enclosing as usize].container.as_deref();
        match call.receiver {
            CallReceiver::Function(reference) | CallReceiver::FunctionNamespace(reference) => {
                let context = &file.contexts[reference.ctx as usize];
                let candidates = context.function_candidates(&reference.name);
                self.function(candidates.iter().map(String::as_str), offset);
            }
            CallReceiver::FunctionCallable(name) => self.function(std::iter::once(name), offset),
            CallReceiver::FunctionFallback(preferred, name) => {
                self.function([preferred, name], offset)
            }
            CallReceiver::Member(member) => {
                if let Some(ty) = references::receiver_type(self.server, &member.receiver, class) {
                    self.method(&ty, &member.name, offset);
                }
            }
            CallReceiver::MethodCallable(ty, name) => {
                self.method(&types::resolve_value(&self.server.index, ty), name, offset)
            }
            CallReceiver::DeferredCallable(target) => self.callable(target, offset),
            CallReceiver::Constructor(class) => {
                self.constructor(util::constructor_target(self.server, class), offset)
            }
            CallReceiver::AnonymousConstructor(target) => match target {
                AnonymousConstructor::Declared(index) => self.project(file, *index, offset),
                _ => self.constructor(
                    util::anonymous_constructor_target(self.server, target),
                    offset,
                ),
            },
        }
    }

    fn call(&mut self, call: &CallSite, contexts: &[NsContext], file: &'a FileIndex) {
        let offset = call.span.start;
        match &call.target {
            CallTarget::Function(name) => {
                let candidates = contexts[call.ctx as usize].function_candidates(name);
                self.function(candidates.iter().map(String::as_str), offset);
            }
            CallTarget::Method { receiver, name, .. } => {
                let ty = types::resolve_value(&self.server.index, &call.receiver_type);
                let ty = if ty == TypeRef::Unknown {
                    references::receiver_type(
                        self.server,
                        receiver,
                        call.enclosing_class.as_deref(),
                    )
                    .unwrap_or_default()
                } else {
                    ty
                };
                self.method(&ty, name, offset);
            }
            CallTarget::Constructor { class } => {
                self.constructor(util::constructor_target(self.server, class), offset);
            }
            CallTarget::AnonymousConstructor { target, .. } => match target {
                AnonymousConstructor::Declared(index) => {
                    self.project(file, *index, offset);
                }
                _ => self.constructor(
                    util::anonymous_constructor_target(self.server, target),
                    offset,
                ),
            },
            CallTarget::Callable(target) => self.callable(target, offset),
        }
    }

    fn callable(&mut self, target: &CallbackResult, offset: u32) {
        let Some(target) = target.resolve_current_call_target(&self.server.index) else {
            return;
        };
        match target.as_ref() {
            CallbackResult::FunctionCallable { candidates, .. } => {
                self.function(candidates.iter().map(String::as_str), offset)
            }
            CallbackResult::MethodCallable { receiver, name, .. } => {
                self.method(
                    &types::resolve_value(&self.server.index, receiver),
                    name,
                    offset,
                );
            }
            CallbackResult::Branches(branches) => {
                for branch in branches.iter() {
                    self.callable(branch, offset);
                }
            }
            _ => {}
        }
    }

    fn function<'b>(&mut self, candidates: impl IntoIterator<Item = &'b str>, offset: u32) {
        for candidate in candidates {
            let declarations = self.server.index.function_decls(candidate);
            if !declarations.is_empty() {
                for location in declarations {
                    if let Some(file) = self.server.index.file(&location.path) {
                        self.project(file, location.index, offset);
                    }
                }
                return;
            }
            if let Some(function) = self.server.index.builtins.function(candidate) {
                self.contract(function.doc, &NsContext::default(), None, Some(offset));
                return;
            }
        }
    }

    fn method(&mut self, receiver: &TypeRef, name: &str, offset: u32) {
        for receiver in receiver.alternatives() {
            let sources = types::member_sources(&self.server.index, receiver);
            let (target, _) = types::method_from_sources(&self.server.index, &sources, name);
            if let MethodLookup::Found(owner, method, _) = target {
                match method {
                    MethodDeclaration::Project(file, index) => {
                        self.project(file, index, offset);
                    }
                    MethodDeclaration::Builtin(method) => {
                        self.contract(
                            method.doc,
                            &NsContext::default(),
                            Some(&owner),
                            Some(offset),
                        );
                    }
                }
            }
        }
    }

    fn constructor(&mut self, target: Option<(String, util::MemberTarget)>, offset: u32) {
        match target {
            Some((_, util::MemberTarget::Project(location))) => {
                if let Some(file) = self.server.index.file(&location.path) {
                    self.project(file, location.index, offset);
                }
            }
            Some((owner, util::MemberTarget::Builtin(member))) => {
                self.contract(
                    member.doc,
                    &NsContext::default(),
                    Some(&owner),
                    Some(offset),
                );
            }
            None => {}
        }
    }

    fn contract(
        &mut self,
        doc: Option<&str>,
        context: &NsContext,
        class: Option<&str>,
        offset: Option<u32>,
    ) -> bool {
        let Some(doc) = doc.filter(|doc| doc.contains("throws")) else {
            return false;
        };
        let parent = class.and_then(|class| self.server.index.class_parent(class));
        let exceptions = docblock::parse(doc).throws;
        for ty in &exceptions {
            let ty = types::parse_type_text(ty, context, class, parent.as_deref());
            self.record(&ty, offset);
        }
        !exceptions.is_empty()
    }
}

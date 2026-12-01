use super::{Definition, XSD, child_nodes, qname};
use std::collections::{HashMap, HashSet};
use xmloxide::tree::{Document, NodeId};

pub(super) type Declaration<'a> = (&'a Definition, NodeId, NodeId);

pub(super) struct Leaf<'a> {
    pub declaration: Declaration<'a>,
    pub occurrence: Declaration<'a>,
    pub min_occurs: usize,
    pub max_occurs: Option<usize>,
}

#[derive(Clone)]
pub(super) struct Model {
    pub optional: bool,
    pub kind: ModelKind,
}

#[derive(Clone)]
pub(super) enum ModelKind {
    Element(usize),
    Any,
    Sequence(Vec<Model>),
    Choice(Vec<Model>),
    Group(Box<Model>),
}

impl Model {
    pub fn selects_branches(&self) -> bool {
        self.optional
            || match &self.kind {
                ModelKind::Choice(_) | ModelKind::Group(_) | ModelKind::Any => true,
                ModelKind::Sequence(children) => children.iter().any(Self::selects_branches),
                ModelKind::Element(_) => false,
            }
    }

    pub fn has_any(&self) -> bool {
        match &self.kind {
            ModelKind::Any => true,
            ModelKind::Sequence(children) | ModelKind::Choice(children) => {
                children.iter().any(Self::has_any)
            }
            ModelKind::Group(model) => model.has_any(),
            ModelKind::Element(_) => false,
        }
    }

    pub fn offset(&self, offset: usize) -> Self {
        let kind = match &self.kind {
            ModelKind::Element(index) => ModelKind::Element(index + offset),
            ModelKind::Any => ModelKind::Any,
            ModelKind::Sequence(children) => {
                ModelKind::Sequence(children.iter().map(|m| m.offset(offset)).collect())
            }
            ModelKind::Choice(children) => {
                ModelKind::Choice(children.iter().map(|m| m.offset(offset)).collect())
            }
            ModelKind::Group(model) => ModelKind::Group(Box::new(model.offset(offset))),
        };
        Self {
            optional: self.optional,
            kind,
        }
    }
}

pub(super) struct ParticleCatalog<'a> {
    elements: HashMap<(&'a str, &'a str), Declaration<'a>>,
    groups: HashMap<(&'a str, &'a str), Declaration<'a>>,
    documents: Vec<&'a Definition>,
}

impl<'a> ParticleCatalog<'a> {
    pub fn new(schemas: &[(&'a Definition, NodeId)]) -> Self {
        let mut catalog = Self {
            elements: HashMap::new(),
            groups: HashMap::new(),
            documents: Vec::new(),
        };
        for &(definition, schema) in schemas {
            let doc = &definition.doc;
            let target = doc
                .attribute(schema, "targetNamespace")
                .unwrap_or(definition.namespace());
            if !catalog
                .documents
                .iter()
                .any(|candidate| std::ptr::eq(*candidate, definition))
            {
                catalog.documents.push(definition);
            }
            for (kind, entries) in [
                ("element", &mut catalog.elements),
                ("group", &mut catalog.groups),
            ] {
                for node in child_nodes(doc, schema, XSD, kind) {
                    if let Some(name) = doc.attribute(node, "name") {
                        entries.insert((target, name), (definition, schema, node));
                    }
                }
            }
        }
        catalog
    }

    pub fn anonymous_key(&self, definition: &Definition, element: NodeId) -> String {
        let document = self
            .documents
            .iter()
            .position(|candidate| std::ptr::eq(*candidate, definition))
            .unwrap();
        format!("@{document}:{element:?}")
    }

    pub fn fields(
        &self,
        declaration: Declaration<'a>,
    ) -> Result<(Vec<Leaf<'a>>, Option<Model>), String> {
        let mut state = Traversal {
            catalog: self,
            leaves: Vec::new(),
            groups: HashSet::new(),
            error: None,
        };
        let model = state.model(declaration, None, 64);
        if let Some(error) = state.error {
            return Err(error);
        }
        Ok((state.leaves, model))
    }

    fn reference(&self, (definition, schema, node): Declaration<'a>) -> Option<(&'a str, &'a str)> {
        let doc = &definition.doc;
        let name = doc.attribute(node, "ref")?;
        let (namespace, local) = qname(doc, node, name);
        let target = doc
            .attribute(schema, "targetNamespace")
            .unwrap_or(definition.namespace());
        Some((namespace.filter(|ns| *ns != XSD).unwrap_or(target), local))
    }
}

struct Traversal<'a, 'b> {
    catalog: &'b ParticleCatalog<'a>,
    leaves: Vec<Leaf<'a>>,
    groups: HashSet<(&'a str, &'a str)>,
    error: Option<String>,
}

impl<'a> Traversal<'a, '_> {
    fn model(
        &mut self,
        occurrence: Declaration<'a>,
        repeated_choice: Option<Option<usize>>,
        depth: usize,
    ) -> Option<Model> {
        if depth == 0 {
            return None;
        }
        let (definition, schema, node) = occurrence;
        let doc = &definition.doc;
        let min = if repeated_choice.is_some() {
            0
        } else {
            doc.attribute(node, "minOccurs")
                .and_then(|value| value.parse().ok())
                .unwrap_or(1)
        };
        let max = repeated_choice.unwrap_or_else(|| max_occurs(doc, node));
        let repeated = doc.node_name(node) == Some("choice") && max != Some(1);
        let kind = match doc.node_name(node)? {
            "element" => {
                // php_schema.c schema_element_fixup: ref to XSD "schema" is
                // XSD_ANYXML, not a catalog lookup (and not a hard error).
                let xsd_schema = doc.attribute(node, "ref").is_some_and(|name| {
                    let (namespace, local) = qname(doc, node, name);
                    namespace == Some(XSD) && local == "schema"
                });
                let declaration = if xsd_schema {
                    occurrence
                } else {
                    match self.catalog.reference(occurrence) {
                        Some(reference) => *self.catalog.elements.get(&reference)?,
                        None => occurrence,
                    }
                };
                if !xsd_schema {
                    declaration.0.doc.attribute(declaration.2, "name")?;
                }
                let index = self.leaves.len();
                self.leaves.push(Leaf {
                    declaration,
                    occurrence,
                    min_occurs: min,
                    max_occurs: max,
                });
                ModelKind::Element(index)
            }
            "group" if doc.attribute(node, "ref").is_some() => {
                let reference = self.catalog.reference(occurrence)?;
                let Some(declaration) = self.catalog.groups.get(&reference).copied() else {
                    return None;
                };
                if !self.groups.insert(reference) {
                    // php_schema.c schema_content_model_fixup: a group ref already
                    // on the fix-up stack is a hard schema error, not an empty model.
                    self.error = Some(format!(
                        "Parsing Schema: recursive group 'ref' attribute '{}:{}'",
                        reference.0, reference.1
                    ));
                    return None;
                }
                let model = self.model(declaration, None, depth - 1);
                self.groups.remove(&reference);
                ModelKind::Group(Box::new(model?))
            }
            "any" => ModelKind::Any,
            "sequence" | "all" | "choice" | "group" | "complexType" | "extension"
            | "restriction" => {
                let mut children = doc
                    .children(node)
                    .filter(|&child| doc.node_namespace(child) == Some(XSD))
                    .filter_map(|child| {
                        self.model(
                            (definition, schema, child),
                            repeated.then_some(max),
                            depth - 1,
                        )
                    })
                    .collect::<Vec<_>>();
                if children.is_empty() {
                    return None;
                }
                match doc.node_name(node) {
                    Some("choice") if !repeated => ModelKind::Choice(children),
                    Some("complexType" | "extension" | "restriction" | "group")
                        if children.len() == 1 =>
                    {
                        return children.pop();
                    }
                    _ => ModelKind::Sequence(children),
                }
            }
            _ => return None,
        };
        Some(Model {
            optional: min == 0 && !repeated,
            kind,
        })
    }
}

fn max_occurs(doc: &Document, node: NodeId) -> Option<usize> {
    match doc.attribute(node, "maxOccurs") {
        Some("unbounded") => None,
        Some(max) => max.parse().ok(),
        None => Some(1),
    }
}

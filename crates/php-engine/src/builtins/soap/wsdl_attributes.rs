use super::particles::ParticleCatalog;
use super::{Definition, XSD, child, qname, wire_type};
use std::collections::{HashMap, HashSet};
use xmloxide::tree::NodeId;

pub(super) const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
const XML: &str = XML_NS;

#[derive(Clone)]
pub(super) struct Attribute {
    pub name: String,
    pub wire_name: String,
    pub kind: Option<String>,
    pub default: Option<String>,
    pub fixed: Option<String>,
}

#[derive(Default)]
pub(super) struct Profile {
    pub attributes: Vec<Attribute>,
    pub simple: Option<String>,
    pub derived: bool,
}

#[derive(Clone, Copy)]
struct Node<'a> {
    definition: &'a Definition,
    schema: NodeId,
    node: NodeId,
}

impl<'a> Node<'a> {
    fn namespace(self) -> &'a str {
        self.definition
            .doc
            .attribute(self.schema, "targetNamespace")
            .unwrap_or(self.definition.namespace())
    }

    fn lookup(self, name: &str) -> String {
        let (namespace, local) = qname(&self.definition.doc, self.node, name);
        wire_type(namespace.unwrap_or_else(|| self.namespace()), local)
    }

    fn at(self, node: NodeId) -> Self {
        Self { node, ..self }
    }
}

#[derive(Default)]
struct Catalog<'a> {
    attrs: HashMap<String, Node<'a>>,
    groups: HashMap<String, Node<'a>>,
    simple: HashMap<String, Node<'a>>,
    complex: HashMap<String, Node<'a>>,
}

pub(super) fn definitions(
    schemas: &[(&Definition, NodeId)],
    particles: &ParticleCatalog<'_>,
) -> Result<HashMap<String, Profile>, String> {
    let mut catalog = Catalog::default();
    let mut anonymous = Vec::new();
    for &(definition, schema) in schemas {
        let doc = &definition.doc;
        for n in doc
            .children(schema)
            .filter(|&n| doc.node_namespace(n) == Some(XSD))
        {
            let Some(name) = doc.attribute(n, "name") else {
                continue;
            };
            let node = Node {
                definition,
                schema,
                node: n,
            };
            let key = wire_type(node.namespace(), name);
            match doc.node_name(n) {
                Some("attribute") => {
                    catalog.attrs.insert(key, node);
                }
                Some("attributeGroup") => {
                    catalog.groups.insert(key, node);
                }
                Some("simpleType") => {
                    catalog.simple.insert(key, node);
                }
                Some("complexType") => {
                    catalog.complex.insert(key, node);
                }
                _ => {}
            }
        }
        let mut stack = vec![schema];
        while let Some(node) = stack.pop() {
            if doc.node_name(node) == Some("element")
                && let Some(complex) = child(doc, node, XSD, "complexType")
            {
                anonymous.push((
                    particles.anonymous_key(definition, node),
                    Node {
                        definition,
                        schema,
                        node: complex,
                    },
                ));
            }
            stack.extend(
                doc.children(node)
                    .filter(|&node| doc.node_namespace(node) == Some(XSD)),
            );
        }
    }
    let mut profiles = HashMap::new();
    for (key, node) in catalog
        .complex
        .iter()
        .map(|(key, node)| (key.clone(), *node))
        .chain(anonymous)
    {
        let profile = catalog.profile(node, &mut HashSet::new())?;
        if !profile.attributes.is_empty() || profile.simple.is_some() {
            profiles.insert(key, profile);
        }
    }
    Ok(profiles)
}

impl Catalog<'_> {
    fn profile(&self, node: Node<'_>, seen: &mut HashSet<String>) -> Result<Profile, String> {
        let doc = &node.definition.doc;
        let simple = child(doc, node.node, XSD, "simpleContent");
        let model = simple.or_else(|| child(doc, node.node, XSD, "complexContent"));
        let extension = model.and_then(|n| child(doc, n, XSD, "extension"));
        let derivation =
            extension.or_else(|| model.and_then(|n| child(doc, n, XSD, "restriction")));
        let body = node.at(derivation.unwrap_or(node.node));
        let mut profile = Profile {
            derived: derivation.is_some(),
            ..Profile::default()
        };
        if let Some(base) = derivation.and_then(|n| doc.attribute(n, "base")) {
            let base = body.lookup(base);
            if let Some(parent) = self.complex.get(&base) {
                if seen.len() < 128 && seen.insert(base.clone()) {
                    let base = self.profile(*parent, seen)?;
                    profile.simple = base.simple;
                    if extension.is_some() {
                        profile.attributes = base.attributes;
                    }
                }
            } else if simple.is_some() {
                profile.simple = self.primitive(base);
            }
        }
        self.push_attributes(body, &mut profile.attributes, &mut HashSet::new())?;
        Ok(profile)
    }

    fn primitive(&self, mut kind: String) -> Option<String> {
        let mut seen = HashSet::new();
        while let Some(ty) = self.simple.get(&kind) {
            if !seen.insert(kind) {
                return None;
            }
            let doc = &ty.definition.doc;
            let restriction = child(doc, ty.node, XSD, "restriction")?;
            kind = ty
                .at(restriction)
                .lookup(doc.attribute(restriction, "base")?);
        }
        (!kind.starts_with('{')).then_some(kind)
    }

    fn push_attributes(
        &self,
        body: Node<'_>,
        out: &mut Vec<Attribute>,
        groups: &mut HashSet<String>,
    ) -> Result<(), String> {
        let doc = &body.definition.doc;
        for n in doc
            .children(body.node)
            .filter(|&n| doc.node_namespace(n) == Some(XSD))
        {
            let declaration = body.at(n);
            if doc.node_name(n) == Some("attributeGroup") {
                if let Some(name) = doc.attribute(n, "ref") {
                    let key = declaration.lookup(name);
                    if let Some(group) = self.groups.get(&key).copied() {
                        if groups.contains(&key) {
                            // php_schema.c schema_attributegroup_fixup rejects a group
                            // already on the fix-up stack. The stored ref is ns:local.
                            let (namespace, local) = qname(doc, n, name);
                            let namespace = namespace.unwrap_or_else(|| declaration.namespace());
                            return Err(format!(
                                "Parsing Schema: recursive attributeGroup 'ref' attribute '{namespace}:{local}'"
                            ));
                        }
                        if groups.len() < 128 {
                            groups.insert(key.clone());
                            self.push_attributes(group, out, groups)?;
                            groups.remove(&key);
                        }
                    }
                }
                continue;
            }
            if doc.node_name(n) != Some("attribute") {
                continue;
            }
            if let Some(attribute) = self.attribute(declaration) {
                let index = out.iter().position(|other| other.name == attribute.name);
                match (doc.attribute(n, "use") == Some("prohibited"), index) {
                    (true, Some(index)) => {
                        out.remove(index);
                    }
                    (true, None) => {}
                    (false, Some(index)) => out[index] = attribute,
                    (false, None) => out.push(attribute),
                }
            }
        }
        Ok(())
    }

    fn attribute(&self, usage: Node<'_>) -> Option<Attribute> {
        let usage_doc = &usage.definition.doc;
        let reference = usage_doc.attribute(usage.node, "ref");
        let key = reference.map(|r| usage.lookup(r));
        // php_schema.c schema_attribute_fixup: an unresolved attribute ref still
        // keeps the local name after ':' (xml:base / xlink:href → base / href).
        let node = match &key {
            Some(key) => match self.attrs.get(key) {
                Some(node) => *node,
                None => {
                    let (namespace, local) = qname(usage_doc, usage.node, reference?);
                    let namespace = namespace.unwrap_or("");
                    let wire_name = if !namespace.is_empty() {
                        format!("{{{namespace}}}{local}")
                    } else {
                        local.to_owned()
                    };
                    let value = |field| usage_doc.attribute(usage.node, field).map(str::to_owned);
                    return Some(Attribute {
                        name: local.to_owned(),
                        wire_name,
                        kind: None,
                        default: value("default"),
                        fixed: value("fixed"),
                    });
                }
            },
            None => usage,
        };
        let doc = &node.definition.doc;
        let name = doc.attribute(node.node, "name")?;
        let form = usage_doc
            .attribute(usage.node, "form")
            .or_else(|| doc.attribute(node.node, "form"))
            .or_else(|| doc.attribute(node.schema, "attributeFormDefault"));
        let namespace = node.namespace();
        let wire_name = if !namespace.is_empty() && (form == Some("qualified") || namespace == XML)
        {
            format!("{{{namespace}}}{name}")
        } else {
            name.to_owned()
        };
        let kind = if let Some(kind) = doc.attribute(node.node, "type") {
            self.primitive(node.lookup(kind))
        } else {
            child(doc, node.node, XSD, "simpleType")
                .and_then(|s| child(doc, s, XSD, "restriction"))
                .and_then(|r| self.primitive(node.at(r).lookup(doc.attribute(r, "base")?)))
        };
        let value = |field| {
            usage_doc
                .attribute(usage.node, field)
                .or_else(|| doc.attribute(node.node, field))
                .map(str::to_owned)
        };
        Some(Attribute {
            name: name.to_owned(),
            wire_name,
            kind,
            default: value("default"),
            fixed: value("fixed"),
        })
    }
}

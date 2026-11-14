//! Xee execution for the supported XSLT 1.0 instructions.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use xee_interpreter::{context::StaticContext, interpreter::Program, xml::Documents};
use xmloxide::tree::NodeKind;
use xmloxide::{Document, NodeId};

use crate::builtins::dom::{self, ffi};
use crate::vm::Vm;

mod html;

const XSL: &str = "http://www.w3.org/1999/XSL/Transform";
const MAX_STYLESHEET_BYTES: usize = 16 * 1024;
const MAX_INCLUDE_DEPTH: usize = 8;
const MAX_INPUT_BYTES: usize = 64 * 1024;
const MAX_TREE_NODES: usize = 512;
const MAX_DISPATCH_DEPTH: usize = 32;
const MAX_EXPANDED_TEXT: usize = 16 * 1024 * 1024;

pub(super) struct Stylesheet {
    program: Program,
    line_attribute: Option<String>,
    value_of_count: usize,
    parameters: Option<RefCell<Parameters>>,
    output: Output,
    documents: Vec<String>,
    base: Vec<u8>,
}

#[derive(Default)]
struct Output {
    method: Option<OutputMethod>,
    encoding: Option<(String, Encoding)>,
    version: Option<String>,
    omit_declaration: Option<bool>,
    standalone: Option<bool>,
    suppress_final_newline: Option<bool>,
    html_indent: Option<bool>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OutputMethod {
    Xml,
    Text,
    Html,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Encoding {
    Utf8,
    Latin1,
    Ascii,
}

impl Output {
    fn parse(attributes: &[xmloxide::Attribute]) -> Option<Self> {
        let mut output = Self::default();
        for attr in attributes
            .iter()
            .filter(|attr| !namespace_declaration(attr))
        {
            let value = attr.value.as_str();
            match attr.name.as_str() {
                "method" => {
                    output.method = Some(match value {
                        "xml" => OutputMethod::Xml,
                        "text" => OutputMethod::Text,
                        "html" => OutputMethod::Html,
                        _ => return None,
                    })
                }
                "encoding" if value.eq_ignore_ascii_case("UTF-8") => {
                    output.encoding = Some((value.to_owned(), Encoding::Utf8));
                }
                "encoding" if value.eq_ignore_ascii_case("ISO-8859-1") => {
                    output.encoding = Some((value.to_owned(), Encoding::Latin1));
                }
                "encoding" if value.eq_ignore_ascii_case("US-ASCII") => {
                    output.encoding = Some((value.to_owned(), Encoding::Ascii));
                }
                "version" if matches!(value, "1.0" | "1.1") => {
                    output.version = Some(value.to_owned())
                }
                "omit-xml-declaration" if matches!(value, "yes" | "no") => {
                    output.omit_declaration = Some(value == "yes")
                }
                "standalone" if matches!(value, "yes" | "no") => {
                    output.standalone = Some(value == "yes")
                }
                "indent" if matches!(value, "yes" | "no") => {
                    output.html_indent = Some(value == "yes");
                    output.suppress_final_newline = Some(value == "no");
                }
                _ => return None,
            }
        }
        Some(output)
    }

    fn merge(self, higher: Self) -> Self {
        Self {
            method: higher.method.or(self.method),
            encoding: higher.encoding.or(self.encoding),
            version: higher.version.or(self.version),
            omit_declaration: higher.omit_declaration.or(self.omit_declaration),
            standalone: higher.standalone.or(self.standalone),
            suppress_final_newline: higher
                .suppress_final_newline
                .or(self.suppress_final_newline),
            html_indent: higher.html_indent.or(self.html_indent),
        }
    }

    fn version(&self) -> &str {
        self.version.as_deref().unwrap_or("1.0")
    }
}

pub(super) type Parameter = (Vec<u8>, crate::zval::ZStr);

struct Parameters {
    sheet: xmloxide::Document,
    references: Vec<(xmloxide::NodeId, String, String)>,
    names: HashSet<String>,
}

impl Stylesheet {
    pub(super) fn compile(vm: &mut Vm, doc: ffi::xmlDocPtr) -> Option<Self> {
        let bytes = xml(doc)?;
        if bytes.len() > MAX_STYLESHEET_BYTES {
            return None;
        }
        let mut sheet = xmloxide::parser::parse_str(std::str::from_utf8(&bytes).ok()?).ok()?;
        if !sheet.diagnostics.is_empty() {
            return None;
        }
        let root = sheet.root_element()?;
        if sheet.node_namespace(root) != Some(XSL)
            || !matches!(sheet.node_name(root), Some("stylesheet" | "transform"))
            || sheet.attribute(root, "version") != Some("1.0")
            || sheet.attributes(root).iter().any(|attr| {
                !namespace_declaration(attr) && (attr.name != "version" || attr.prefix.is_some())
            })
        {
            return None;
        }
        let base = dom::xmlbytes(unsafe { ffi::php_dom_shim_doc_url(doc) }).unwrap_or_default();
        let mut remaining = MAX_STYLESHEET_BYTES - bytes.len();
        let mut element_lines = literal_element_lines(doc, &sheet);
        let mut modules = StylesheetModules::default();
        expand_modules(
            vm,
            &mut sheet,
            root,
            &base,
            &mut remaining,
            0,
            &mut element_lines,
            &mut modules,
        )?;
        expand_named_templates(&mut sheet, root, &mut element_lines, &modules)?;
        let mut value_of = Vec::new();
        let mut documents = Vec::new();
        let mut declarations = HashMap::new();
        let mut references = Vec::new();
        let mut literal_text = Vec::new();
        let mut attribute_templates = Vec::new();
        let mut attribute_expressions = 0usize;
        let mut has_literal_elements = false;
        let mut has_result_namespace = false;
        let mut output_declarations = Vec::new();
        let mut loop_template = None;
        let mut loop_selects_children = false;
        let mut templates = HashSet::new();
        let mut template_priorities = Vec::new();
        let mut apply_imports = Vec::new();
        let mut parameter_nodes = Vec::new();
        let mut parameter_levels = HashSet::new();
        let mut dispatching_templates = HashSet::new();
        let mut current_template = None;
        for node in std::iter::once(root).chain(sheet.descendants(root)) {
            match &sheet.node(node).kind {
                NodeKind::Element { attributes, .. } => {
                    let mut ordinary = 0;
                    for attr in attributes {
                        if namespace_declaration(attr) {
                            has_result_namespace |= attr.value != XSL;
                        } else {
                            ordinary += 1;
                        }
                    }
                    if attributes.iter().any(|attr| {
                        !namespace_declaration(attr)
                            && (attr.prefix.is_some()
                                || sheet.node_namespace(node).is_some()
                                    && attr.value.contains(['{', '}']))
                    }) {
                        return None;
                    }
                    match (sheet.node_namespace(node), sheet.node_name(node)) {
                        (Some(XSL), _) if node == root => {}
                        (Some(XSL), Some("template")) if sheet.parent(node) == Some(root) => {
                            let pattern = sheet.attribute(node, "match")?;
                            let level = modules.precedence(node);
                            if ordinary != 1
                                || !(pattern == "/"
                                    || crate::builtins::xml_names::ncname(
                                        pattern.strip_prefix('/').unwrap_or(pattern).as_bytes(),
                                    ))
                                || !templates.insert((level, pattern))
                            {
                                return None;
                            }
                            if modules.import_count != 0 {
                                let priority = 2 * level + usize::from(pattern.starts_with('/'));
                                template_priorities.push((node, priority));
                            }
                            current_template = Some(node);
                        }
                        (Some(XSL), Some("output")) if sheet.parent(node) == Some(root) => {
                            if has_instruction_content(&sheet, node) {
                                return None;
                            }
                            output_declarations.push((
                                modules.precedence(node),
                                node,
                                Output::parse(attributes)?,
                            ));
                        }
                        (Some(XSL), Some("param")) if sheet.parent(node) == Some(root) => {
                            let name =
                                parameter_name(&sheet, node, sheet.attribute(node, "name")?)?;
                            if ordinary > 2 || has_instruction_content(&sheet, node) {
                                return None;
                            }
                            let default = match sheet.attribute(node, "select") {
                                Some(expr) => xpath_string_literal(expr)?,
                                None if ordinary == 1 => "",
                                None => return None,
                            };
                            let level = modules.precedence(node);
                            if !parameter_levels.insert((level, name.clone())) {
                                return None;
                            }
                            let entry = declarations
                                .entry(name)
                                .or_insert((level, default.to_owned()));
                            if level > entry.0 {
                                *entry = (level, default.to_owned());
                            }
                            parameter_nodes.push(node);
                        }
                        (Some(XSL), Some("text")) if sheet.parent(node) != Some(root) => {
                            if ordinary != 0 {
                                return None;
                            }
                            let mut text = String::new();
                            for child in sheet.children(node) {
                                match &sheet.node(child).kind {
                                    NodeKind::Text { content } | NodeKind::CData { content } => {
                                        text.push_str(content)
                                    }
                                    NodeKind::Comment { .. } => {}
                                    _ => return None,
                                }
                            }
                            literal_text.push((node, text));
                        }
                        (Some(XSL), Some("if")) if sheet.parent(node) != Some(root) => {
                            if ordinary != 1
                                || !sheet.attribute(node, "test").is_some_and(condition)
                            {
                                return None;
                            }
                        }
                        (Some(XSL), Some("choose")) if sheet.parent(node) != Some(root) => {
                            if ordinary != 0 || !valid_choice(&sheet, node) {
                                return None;
                            }
                        }
                        (Some(XSL), Some("when" | "otherwise"))
                            if sheet.parent(node).is_some_and(|parent| {
                                sheet.node_namespace(parent) == Some(XSL)
                                    && sheet.node_name(parent) == Some("choose")
                            }) =>
                        {
                            if sheet.node_name(node) == Some("when") {
                                if ordinary != 1
                                    || !sheet.attribute(node, "test").is_some_and(condition)
                                {
                                    return None;
                                }
                            } else if ordinary != 0 {
                                return None;
                            }
                        }
                        (Some(XSL), Some("apply-templates"))
                            if sheet.parent(node) != Some(root) =>
                        {
                            let template = current_template?;
                            let selects_children =
                                sheet.attribute(node, "select").is_some_and(|path| {
                                    let path = path.trim();
                                    let path = if sheet.attribute(template, "match") == Some("/") {
                                        path.strip_prefix('/').unwrap_or(path)
                                    } else {
                                        path
                                    };
                                    child_path(path)
                                });
                            // A single downward dispatch per template visits each
                            // input node at most once, including built-in rules.
                            if !dispatching_templates.insert(template)
                                || ordinary > 1
                                || ordinary != 0 && !selects_children
                                || has_instruction_content(&sheet, node)
                            {
                                return None;
                            }
                        }
                        (Some(XSL), Some("apply-imports")) if sheet.parent(node) != Some(root) => {
                            let template = current_template?;
                            if ordinary != 0
                                || !dispatching_templates.insert(template)
                                || has_instruction_content(&sheet, node)
                            {
                                return None;
                            }
                            apply_imports.push((node, modules.precedence(template)));
                        }
                        (Some(XSL), Some("value-of" | "for-each"))
                            if sheet.parent(node) != Some(root) =>
                        {
                            if ordinary != 1 {
                                return None;
                            }
                            let select = sheet.attribute(node, "select")?;
                            if sheet.node_name(node) == Some("value-of") {
                                if has_instruction_content(&sheet, node) {
                                    return None;
                                }
                                if let Some(name) = select.trim().strip_prefix('$') {
                                    references.push((node, parameter_name(&sheet, node, name)?));
                                } else if simple_path(select) {
                                    value_of.push((node, format!("({select})[1]")));
                                } else if sheet.parent(node) == current_template
                                    && current_template.is_some_and(|template| {
                                        sheet.attribute(template, "match") == Some("/")
                                    })
                                    && modules.import_count == 0
                                    && !modules.has_includes
                                {
                                    let (href, path) = document_selection(select)?;
                                    let index = documents
                                        .iter()
                                        .position(|name| name == href)
                                        .unwrap_or(documents.len());
                                    if index == documents.len() {
                                        documents.push(href.to_owned());
                                    }
                                    value_of.push((
                                        node,
                                        format!("(doc('urn:php-rs:xsl:{index}'){path})[1]"),
                                    ));
                                } else {
                                    return None;
                                }
                            } else {
                                if !simple_path(select)
                                    || loop_template.replace(current_template?).is_some()
                                {
                                    return None;
                                }
                                loop_selects_children = child_path(select);
                            }
                        }
                        (None, Some(_))
                            if sheet.parent(node) != Some(root)
                                && !attributes.iter().any(namespace_declaration) =>
                        {
                            has_literal_elements = true;
                            for attribute in attributes {
                                if attribute.value.contains(['{', '}']) {
                                    let (value, expressions) =
                                        lower_attribute_template(&attribute.value)?;
                                    attribute_expressions += expressions;
                                    attribute_templates.push((node, attribute.name.clone(), value));
                                }
                            }
                        }
                        _ => return None,
                    }
                }
                NodeKind::CData { .. }
                    if sheet.parent(node).is_some_and(|parent| {
                        sheet.node_namespace(parent) == Some(XSL)
                            && sheet.node_name(parent) == Some("text")
                    }) => {}
                NodeKind::Text { .. } | NodeKind::Comment { .. } => {}
                _ => return None,
            }
        }
        let has_templates = !templates.is_empty();
        drop(templates);
        // Within a precedence level libxslt applies later declarations
        // last. Across levels, unset properties inherit independently.
        output_declarations.sort_by_key(|(level, _, _)| *level);
        let mut output = Output::default();
        for (_, node, settings) in output_declarations {
            output = output.merge(settings);
            sheet.remove_node(node);
        }
        if !has_templates
            // With dispatch, a loop may only walk a fixed number of child
            // steps in a separate template. Each endpoint then has one
            // possible starting node, and the loop cannot repeat dispatch.
            || loop_template.is_some_and(|template| {
                !dispatching_templates.is_empty()
                    && (!loop_selects_children || dispatching_templates.contains(&template))
            })
            || has_literal_elements && has_result_namespace
            || output.html_indent == Some(true) && output.method != Some(OutputMethod::Html)
            || output.method == Some(OutputMethod::Html) && output.version.is_some()
            || output.method == Some(OutputMethod::Text)
                && (output.encoding.is_some()
                    || output.version.is_some()
                    || output.standalone.is_some()
                    || output.omit_declaration == Some(true))
        {
            return None;
        }
        if !apply_imports.is_empty() {
            lower_apply_imports(&mut sheet, root, &apply_imports, &template_priorities);
        }
        for (node, priority) in template_priorities {
            sheet.set_attribute(node, "priority", &priority.to_string());
        }
        let value_of_count =
            value_of.len() + references.len() + literal_text.len() + attribute_expressions;
        for (node, name, value) in attribute_templates {
            sheet.set_attribute(node, &name, &value);
        }
        for (node, text) in literal_text {
            let value_of = sheet.create_node(NodeKind::Element {
                name: "value-of".to_owned(),
                prefix: sheet.node_prefix(node).map(str::to_owned),
                namespace: Some(XSL.to_owned()),
                attributes: sheet.attributes(node).to_vec(),
            });
            set_literal(&mut sheet, value_of, &text);
            sheet.replace_node(node, value_of);
        }
        // XSLT 1.0 converts a node set to the string value of its first node.
        for (node, select) in value_of {
            sheet.set_attribute(node, "select", &select);
        }
        for node in parameter_nodes {
            sheet.remove_node(node);
        }
        for (node, name) in &references {
            let (_, default) = declarations.get(name)?;
            set_literal(&mut sheet, *node, default);
        }
        let line_attribute = element_lines.map(|lines| mark_element_lines(&mut sheet, lines));
        let program = compile_sheet(&sheet)?;
        Some(Self {
            program,
            line_attribute,
            value_of_count,
            parameters: (!declarations.is_empty()).then(|| {
                RefCell::new(Parameters {
                    sheet,
                    references: references
                        .into_iter()
                        .map(|(node, name)| {
                            let (_, default) = &declarations[&name];
                            (node, name, default.clone())
                        })
                        .collect(),
                    names: declarations.into_keys().collect(),
                })
            }),
            output,
            documents,
            base,
        })
    }

    pub(super) fn permits_document_reads(&self, restrictions: i64) -> bool {
        self.documents.is_empty()
            || restrictions & (super::SECPREF_READ_FILE | super::SECPREF_READ_NETWORK) == 0
    }

    pub(super) fn transform(
        &self,
        vm: &mut Vm,
        input: ffi::xmlDocPtr,
        values: &[Parameter],
    ) -> Option<ResultTree> {
        let bound_program = if values.is_empty() {
            None
        } else {
            let mut parameters = self.parameters.as_ref()?.borrow_mut();
            let Parameters {
                sheet,
                references,
                names,
            } = &mut *parameters;
            let mut overrides = HashMap::with_capacity(values.len());
            for (key, value) in values {
                let name = std::str::from_utf8(key).ok()?;
                if !names.contains(name) {
                    return None;
                }
                let text = std::str::from_utf8(value.as_bytes()).ok()?;
                if text.len() > MAX_STYLESHEET_BYTES || !text.chars().all(xml_char) {
                    return None;
                }
                overrides.insert(name, text);
            }
            let mut size = 0usize;
            for (node, name, default) in references {
                let value = overrides.get(name.as_str()).copied().unwrap_or(default);
                size += value.len();
                if size > MAX_STYLESHEET_BYTES {
                    return None;
                }
                set_literal(sheet, *node, value);
            }
            Some(compile_sheet(sheet)?)
        };
        let program = bound_program.as_ref().unwrap_or(&self.program);
        let bytes = xml(input)?;
        if bytes.len() > MAX_INPUT_BYTES {
            return None;
        }
        let mut tree = xot::Xot::new();
        let root = tree.parse(std::str::from_utf8(&bytes).ok()?).ok()?;
        let nodes = check_tree_size(&tree, root)?;
        if self
            .value_of_count
            .saturating_mul(nodes)
            .saturating_mul(bytes.len().max(MAX_STYLESHEET_BYTES))
            > MAX_EXPANDED_TEXT
        {
            return None;
        }
        let mut documents = Documents::new();
        documents.add_root(None, root).ok()?;
        let mut remaining = MAX_INPUT_BYTES - bytes.len();
        for (index, href) in self.documents.iter().enumerate() {
            if vm.ext.libxml.entity_loader_disabled || vm.ext.libxml.entity_loader.is_some() {
                return None;
            }
            let path = include_path(vm, &self.base, href)?;
            let context = vm.ext.libxml.streams_context.clone();
            let name = vm.current_function_name();
            let mut stream = crate::builtins::streams::open_read(vm, &path, &name, &context)?;
            let bytes = stream.read_exact_up_to(remaining + 1, vm)?;
            remaining = remaining.checked_sub(bytes.len())?;
            let text = xmloxide::encoding::decode_to_utf8(&bytes).ok()?;
            if text.contains("<!DOCTYPE") {
                return None;
            }
            let root = tree.parse(&text).ok()?;
            check_tree_size(&tree, root)?;
            let uri = format!("urn:php-rs:xsl:{index}");
            documents
                .add_root(Some(uri.as_str().try_into().ok()?), root)
                .ok()?;
        }
        let mut builder = program.dynamic_context_builder();
        builder.context_node(root).documents(documents);
        let context = builder.build();
        let result = program.runnable(&context).many(&mut tree).ok()?;
        let roots = result
            .iter()
            .map(|item| item.to_node())
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        Some(ResultTree { tree, roots })
    }

    pub(super) fn transform_doc(
        &self,
        vm: &mut Vm,
        input: ffi::xmlDocPtr,
        values: &[Parameter],
    ) -> Option<ffi::xmlDocPtr> {
        let line_attribute = self.line_attribute.as_deref()?;
        let result = self.transform(vm, input, values)?;
        let explicit_html = self.output.method == Some(OutputMethod::Html);
        let is_html = result.is_html(&self.output);
        let doc = unsafe { ffi::xmlNewDoc(dom::cstr(self.output.version().as_bytes()).as_ptr()) };
        if doc.is_null() {
            return None;
        }
        let owner = dom::DocRef::new(doc, false);
        if is_html {
            unsafe { ffi::php_dom_shim_doc_set_type(doc, dom::XML_HTML_DOCUMENT_NODE) };
        }
        if explicit_html {
            unsafe {
                let old = ffi::php_dom_shim_doc_version(doc);
                ffi::php_dom_shim_doc_set_version(doc, std::ptr::null_mut());
                ffi::php_dom_shim_free(old.cast_mut().cast());
                ffi::php_dom_shim_doc_set_standalone(doc, 1);
            }
        }
        if let Some((label, _)) = &self.output.encoding {
            let name =
                unsafe { ffi::php_dom_shim_xml_strdup(dom::cstr(label.as_bytes()).as_ptr()) };
            if name.is_null() {
                return None;
            }
            unsafe { ffi::php_dom_shim_doc_set_encoding(doc, name) };
        }
        result.append_to_doc(doc, line_attribute)?;
        owner.detach();
        Some(doc)
    }

    pub(super) fn transform_output(
        &self,
        vm: &mut Vm,
        input: ffi::xmlDocPtr,
        values: &[Parameter],
    ) -> Option<Vec<u8>> {
        let mut result = self.transform(vm, input, values)?;
        if result.is_html(&self.output) {
            return html::serialize(&mut result, &self.output, self.line_attribute.as_deref());
        }
        let text_output = self.output.method == Some(OutputMethod::Text);
        let body = result.serialize(
            text_output,
            self.output.encoding.is_none(),
            self.line_attribute.as_deref(),
        )?;
        if text_output || body.is_empty() {
            return Some(body.into_bytes());
        }
        let mut xml = String::new();
        if self.output.omit_declaration != Some(true) {
            use std::fmt::Write;
            let _ = write!(xml, "<?xml version=\"{}\"", self.output.version());
            if let Some((label, _)) = &self.output.encoding {
                let _ = write!(xml, " encoding=\"{label}\"");
            }
            if let Some(standalone) = self.output.standalone {
                let value = if standalone { "yes" } else { "no" };
                let _ = write!(xml, " standalone=\"{value}\"");
            }
            xml.push_str("?>\n");
        }
        xml.push_str(&body);
        if self.output.suppress_final_newline != Some(true) {
            xml.push('\n');
        }
        Some(
            match self.output.encoding.as_ref().map(|(_, encoding)| encoding) {
                Some(Encoding::Latin1) => encode_xml(&xml, 255),
                Some(Encoding::Ascii) => encode_xml(&xml, 127),
                _ => xml.into_bytes(),
            },
        )
    }
}

fn namespace_declaration(attribute: &xmloxide::Attribute) -> bool {
    attribute.prefix.as_deref() == Some("xmlns")
        || attribute.prefix.is_none() && attribute.name == "xmlns"
}

fn lower_apply_imports(
    sheet: &mut Document,
    root: NodeId,
    instructions: &[(NodeId, usize)],
    priorities: &[(NodeId, usize)],
) {
    // Each private mode admits just the rules below one import precedence.
    // The ordinary mode remains the destination of explicit child dispatch.
    let mut levels: Vec<_> = instructions.iter().map(|(_, level)| *level).collect();
    levels.sort_unstable();
    levels.dedup();
    let mode_name = |level| format!("php-rs-imports-{level}");
    for &(node, priority) in priorities {
        let mut modes = "#default".to_owned();
        for &level in &levels {
            if priority / 2 < level {
                modes.push(' ');
                modes.push_str(&mode_name(level));
            }
        }
        sheet.set_attribute(node, "mode", &modes);
    }
    for &level in &levels {
        let mode = mode_name(level);
        // With no imported match, the built-in rule visits children in the
        // original mode, where higher-precedence templates are visible again.
        for pattern in ["/", "*"] {
            let template = xsl_element(sheet, root, "template");
            sheet.set_attribute(template, "match", pattern);
            sheet.set_attribute(template, "mode", &mode);
            sheet.set_attribute(template, "priority", "-1");
            let dispatch = xsl_element(sheet, root, "apply-templates");
            sheet.append_child(template, dispatch);
            sheet.append_child(root, template);
        }
    }
    for &(instruction, level) in instructions {
        let dispatch = sheet.create_node(NodeKind::Element {
            name: "apply-templates".to_owned(),
            prefix: sheet.node_prefix(instruction).map(str::to_owned),
            namespace: Some(XSL.to_owned()),
            attributes: sheet.attributes(instruction).to_vec(),
        });
        sheet.set_attribute(dispatch, "select", ".");
        sheet.set_attribute(dispatch, "mode", &mode_name(level));
        sheet.replace_node(instruction, dispatch);
    }
}

fn xsl_element(sheet: &mut Document, scope: NodeId, name: &str) -> NodeId {
    sheet.create_node(NodeKind::Element {
        name: name.to_owned(),
        prefix: sheet.node_prefix(scope).map(str::to_owned),
        namespace: Some(XSL.to_owned()),
        attributes: Vec::new(),
    })
}

#[derive(Default)]
struct StylesheetModules {
    import_count: usize,
    precedence: HashMap<NodeId, usize>,
    has_includes: bool,
}

impl StylesheetModules {
    fn precedence(&self, node: NodeId) -> usize {
        self.precedence
            .get(&node)
            .copied()
            .unwrap_or(self.import_count)
    }
}

fn expand_modules(
    vm: &mut Vm,
    sheet: &mut xmloxide::Document,
    root: xmloxide::NodeId,
    base: &[u8],
    remaining: &mut usize,
    depth: usize,
    element_lines: &mut Option<HashMap<NodeId, u16>>,
    modules: &mut StylesheetModules,
) -> Option<()> {
    let children: Vec<_> = sheet.children(root).collect();
    let mut imports_first = true;
    for node in children {
        match &sheet.node(node).kind {
            NodeKind::Element { .. } => {}
            NodeKind::Comment { .. } => continue,
            NodeKind::Text { content } if content.bytes().all(xml_space) => continue,
            _ => return None,
        }
        let instruction = sheet
            .node_namespace(node)
            .filter(|&ns| ns == XSL)
            .and_then(|_| sheet.node_name(node));
        let import = instruction == Some("import");
        if import && !imports_first {
            return None;
        }
        imports_first &= import;
        if !import && instruction != Some("include") {
            continue;
        }
        modules.has_includes = true;
        if depth == MAX_INCLUDE_DEPTH
            || has_instruction_content(sheet, node)
            || sheet.attributes(node).len() != 1
            || sheet.attributes(node)[0].prefix.is_some()
            || vm.ext.libxml.entity_loader_disabled
            || vm.ext.libxml.entity_loader.is_some()
        {
            return None;
        }
        let href = sheet.attribute(node, "href")?;
        let path = include_path(vm, base, href)?;
        let context = vm.ext.libxml.streams_context.clone();
        let name = vm.current_function_name();
        let mut stream = crate::builtins::streams::open_read(vm, &path, &name, &context)?;
        let bytes = stream.read_exact_up_to(*remaining + 1, vm)?;
        *remaining = remaining.checked_sub(bytes.len())?;
        let text = xmloxide::encoding::decode_to_utf8(&bytes).ok()?;
        if text.contains("<!DOCTYPE") {
            return None;
        }
        let mut source = xmloxide::parser::parse_str(&text).ok()?;
        if !source.diagnostics.is_empty() {
            return None;
        }
        let source_root = source.root_element()?;
        // Matching root attributes preserve the namespace context and
        // inherited stylesheet settings when the declarations are moved.
        let attributes = source.attributes(source_root);
        let parent_attributes = sheet.attributes(root);
        if source.node_namespace(source_root) != Some(XSL)
            || !matches!(
                source.node_name(source_root),
                Some("stylesheet" | "transform")
            )
            || attributes.len() != parent_attributes.len()
            || attributes.iter().any(|attr| {
                !parent_attributes.iter().any(|parent| {
                    attr.name == parent.name
                        && attr.prefix == parent.prefix
                        && attr.value == parent.value
                })
            })
        {
            return None;
        }
        let mut source_lines = element_lines
            .as_ref()
            .and_then(|_| included_element_lines(&source, &text));
        let mut source_modules = StylesheetModules {
            import_count: modules.import_count,
            ..StylesheetModules::default()
        };
        expand_modules(
            vm,
            &mut source,
            source_root,
            &path,
            remaining,
            depth + 1,
            &mut source_lines,
            &mut source_modules,
        )?;
        modules.import_count = source_modules.import_count + usize::from(import);
        if source_lines.is_none() {
            *element_lines = None;
        }
        let mut lines = source_lines.as_ref().zip(element_lines.as_mut());
        for child in source.children(source_root) {
            if matches!(source.node(child).kind, NodeKind::Element { .. }) {
                let copied = copy_stylesheet_node(sheet, &source, child, &mut lines);
                sheet.insert_before(node, copied);
                // An include shares its caller's precedence. Only the
                // declarations that came through an import carry a level.
                let level = if import {
                    Some(source_modules.precedence(child))
                } else {
                    source_modules.precedence.get(&child).copied()
                };
                if let Some(level) = level {
                    modules.precedence.insert(copied, level);
                }
            }
        }
        sheet.remove_node(node);
    }
    Some(())
}

fn include_path(vm: &mut Vm, base: &[u8], href: &str) -> Option<Vec<u8>> {
    use crate::builtins::{fs, streams};

    if href.is_empty() || href.contains(['%', '#', '?', '\\', '\0']) {
        return None;
    }
    let href = href.as_bytes();
    let wrapper = b"compress.zlib://";
    let compressed = href.starts_with(wrapper);
    let file = href.strip_prefix(wrapper).unwrap_or(href);
    if file.is_empty() || file.contains(&b':') {
        return None;
    }
    let inner = if compressed {
        // PHP opens a wrapper's relative payload against the virtual cwd.
        fs::abs_path(vm, file)
    } else {
        if !base.starts_with(b"/") {
            return None;
        }
        let end = base.iter().rposition(|byte| *byte == b'/')? + 1;
        fs::abs_path_from(&base[..end], href)
    };
    if !fs::wrapper_known(vm, b"file:///")
        || streams::user_wrapper_class(vm, b"file:///").is_some()
        || fs::check_open_basedir_ex(vm, &inner, false)
        || !std::fs::metadata(fs::os_path(&inner)).ok()?.is_file()
    {
        return None;
    }
    if compressed {
        if !fs::wrapper_known(vm, href) || streams::user_wrapper_class(vm, href).is_some() {
            return None;
        }
        Some([wrapper.as_slice(), &inner].concat())
    } else {
        Some(inner)
    }
}

fn copy_stylesheet_node(
    target: &mut xmloxide::Document,
    source: &xmloxide::Document,
    node: NodeId,
    lines: &mut Option<(&HashMap<NodeId, u16>, &mut HashMap<NodeId, u16>)>,
) -> NodeId {
    let copied = target.create_node(source.node(node).kind.clone());
    if let Some((source_lines, target_lines)) = lines
        && let Some(&line) = source_lines.get(&node)
    {
        target_lines.insert(copied, line);
    }
    for child in source.children(node) {
        let child = copy_stylesheet_node(target, source, child, lines);
        target.append_child(copied, child);
    }
    copied
}

fn expand_named_templates(
    sheet: &mut Document,
    root: NodeId,
    lines: &mut Option<HashMap<NodeId, u16>>,
    modules: &StylesheetModules,
) -> Option<()> {
    let instruction = |sheet: &Document, node, name| {
        sheet.node_namespace(node) == Some(XSL) && sheet.node_name(node) == Some(name)
    };
    let mut templates = HashMap::new();
    for node in sheet.children(root) {
        if instruction(sheet, node, "template")
            && let Some(name) = sheet.attribute(node, "name")
        {
            if sheet.attributes(node).len() != 1
                || modules.has_includes
                || templates
                    .insert(parameter_name(sheet, node, name)?, node)
                    .is_some()
            {
                return None;
            }
        }
    }
    if templates.is_empty() {
        return Some(());
    }

    // All calls and bodies must see the same namespace bindings when copied.
    // Local parameters and apply-imports depend on the template frame.
    if sheet.descendants(root).any(|node| {
        sheet.attributes(node).iter().any(namespace_declaration)
            || instruction(sheet, node, "apply-imports")
            || instruction(sheet, node, "param") && sheet.parent(node) != Some(root)
    }) {
        return None;
    }

    let mut copied_nodes = 0;
    // Expand leaf templates first. A cycle leaves unresolved calls and makes
    // the stylesheet ineligible for this path.
    for _ in 0..MAX_DISPATCH_DEPTH {
        let calls: Vec<_> = sheet
            .descendants(root)
            .filter(|&node| instruction(sheet, node, "call-template"))
            .collect();
        if calls.is_empty() {
            for template in templates.values() {
                sheet.remove_node(*template);
            }
            return Some(());
        }
        let mut changed = false;
        for call in calls {
            if sheet.attributes(call).len() != 1 || has_instruction_content(sheet, call) {
                return None;
            }
            let name = parameter_name(sheet, call, sheet.attribute(call, "name")?)?;
            let body = *templates.get(&name)?;
            if sheet
                .descendants(body)
                .any(|node| instruction(sheet, node, "call-template"))
            {
                continue;
            }
            copied_nodes += sheet.descendants(body).count();
            if copied_nodes > MAX_TREE_NODES {
                return None;
            }
            let children: Vec<_> = sheet.children(body).collect();
            for child in children {
                let copy = sheet.clone_node(child, true);
                if let Some(lines) = lines.as_mut() {
                    for (source, target) in std::iter::once(child)
                        .chain(sheet.descendants(child))
                        .zip(std::iter::once(copy).chain(sheet.descendants(copy)))
                    {
                        if let Some(&line) = lines.get(&source) {
                            lines.insert(target, line);
                        }
                    }
                }
                sheet.insert_before(call, copy);
            }
            sheet.remove_node(call);
            changed = true;
        }
        if !changed || xmloxide::serial::serialize(sheet).len() > MAX_STYLESHEET_BYTES {
            return None;
        }
    }
    None
}

// PHP stores explicitly namespaced parameters with Clark notation. Resolve
// stylesheet QNames at the declaration or reference, including rebinding.
fn parameter_name(
    sheet: &xmloxide::Document,
    mut node: xmloxide::NodeId,
    name: &str,
) -> Option<String> {
    use crate::builtins::xml_names::ncname;
    let Some((prefix, local)) = name.split_once(':') else {
        return ncname(name.as_bytes()).then(|| name.to_owned());
    };
    if !ncname(prefix.as_bytes()) || !ncname(local.as_bytes()) {
        return None;
    }
    loop {
        if let Some(declaration) = sheet
            .attributes(node)
            .iter()
            .find(|attr| attr.prefix.as_deref() == Some("xmlns") && attr.name == prefix)
        {
            if declaration.value.is_empty() || declaration.value.contains('}') {
                return None;
            }
            return Some(format!("{{{}}}{local}", declaration.value));
        }
        node = sheet.parent(node)?;
    }
}

fn compile_sheet(sheet: &xmloxide::Document) -> Option<Program> {
    let source = xmloxide::serial::serialize(sheet);
    if source.len() > MAX_INPUT_BYTES {
        return None;
    }
    xee_xslt_compiler::parse(StaticContext::default(), &source).ok()
}

fn xpath_string_literal(expression: &str) -> Option<&str> {
    let expression = expression.trim();
    let quote = expression.chars().next()?;
    if !matches!(quote, '\'' | '"') {
        return None;
    }
    let value = expression.strip_prefix(quote)?.strip_suffix(quote)?;
    (!value.contains(quote)).then_some(value)
}

fn document_selection(expression: &str) -> Option<(&str, &str)> {
    use crate::builtins::xml_names::ncname;

    let argument = expression.trim().strip_prefix("document")?.trim_start();
    let argument = argument.strip_prefix('(')?.trim_start();
    let quote = argument.chars().next()?;
    if !matches!(quote, '\'' | '"') {
        return None;
    }
    let (uri, rest) = argument[1..].split_once(quote)?;
    let path = rest.trim_start().strip_prefix(')')?.trim();
    if !path.is_empty()
        && !path.strip_prefix('/')?.split('/').all(|step| {
            let name = step.strip_prefix('@').unwrap_or(step);
            name == "*"
                || ncname(name.as_bytes())
                || name.split_once(':').is_some_and(|(prefix, local)| {
                    ncname(prefix.as_bytes()) && (local == "*" || ncname(local.as_bytes()))
                })
        })
    {
        return None;
    }
    Some((uri, path))
}

fn check_tree_size(tree: &xot::Xot, root: xot::Node) -> Option<usize> {
    let mut depth = 0;
    let mut nodes = 0;
    for edge in tree.traverse(root) {
        match edge {
            xot::NodeEdge::Start(_) => {
                depth += 1;
                nodes += 1;
                if depth > MAX_DISPATCH_DEPTH || nodes > MAX_TREE_NODES {
                    return None;
                }
            }
            xot::NodeEdge::End(_) => depth -= 1,
        }
    }
    Some(nodes)
}

fn set_literal(sheet: &mut xmloxide::Document, node: xmloxide::NodeId, value: &str) {
    // XPath 3.1 escapes its string delimiter by doubling it. The XML
    // serializer separately protects the surrounding select attribute.
    sheet.set_attribute(node, "select", &format!("'{}'", value.replace('\'', "''")));
}

fn xml_char(ch: char) -> bool {
    matches!(ch as u32, 9 | 10 | 13 | 0x20..=0xd7ff | 0xe000..=0xfffd | 0x10000..=0x10ffff)
}

pub(super) struct ResultTree {
    tree: xot::Xot,
    roots: Vec<xot::Node>,
}

impl ResultTree {
    fn is_html(&self, output: &Output) -> bool {
        if let Some(method) = output.method {
            return method == OutputMethod::Html;
        }
        self.roots
            .iter()
            .copied()
            .find(|&node| {
                !self.tree.text_str(node).is_some_and(|text| {
                    text.bytes()
                        .all(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r'))
                })
            })
            .and_then(|node| self.tree.element(node))
            .is_some_and(|element| {
                let (name, namespace) = self.tree.name_ns_str(element.name());
                namespace.is_empty() && name.eq_ignore_ascii_case("html")
            })
    }

    fn serialize(
        &self,
        text_output: bool,
        escape_non_ascii_attributes: bool,
        line_attribute: Option<&str>,
    ) -> Option<String> {
        let mut xml = String::new();
        for &root in &self.roots {
            for edge in self.tree.traverse(root) {
                let (node, opening) = match edge {
                    xot::NodeEdge::Start(node) => (node, true),
                    xot::NodeEdge::End(node) => (node, false),
                };
                if let Some(element) = self.tree.element(node) {
                    let (name, namespace) = self.tree.name_ns_str(element.name());
                    if !namespace.is_empty() {
                        return None;
                    }
                    if text_output {
                        continue;
                    }
                    let empty = self.tree.first_child(node).is_none();
                    if opening {
                        xml.push('<');
                        xml.push_str(name);
                        for (name, value) in self.tree.attributes(node).iter() {
                            let (local, namespace) = self.tree.name_ns_str(name);
                            if !namespace.is_empty() {
                                return None;
                            }
                            if Some(local) == line_attribute {
                                continue;
                            }
                            xml.push(' ');
                            xml.push_str(local);
                            xml.push_str("=\"");
                            escape_xml(&mut xml, value, true, escape_non_ascii_attributes);
                            xml.push('"');
                        }
                        xml.push_str(if empty { "/>" } else { ">" });
                    } else if !empty {
                        xml.push_str("</");
                        xml.push_str(name);
                        xml.push('>');
                    }
                } else if opening {
                    let text = self.tree.text_str(node)?;
                    if text_output {
                        xml.push_str(text);
                    } else {
                        escape_xml(&mut xml, text, false, false);
                    }
                }
            }
        }
        Some(xml)
    }

    fn append_to_doc(&self, doc: ffi::xmlDocPtr, line_attribute: &str) -> Option<()> {
        let mut parent = doc.cast();
        for &root in &self.roots {
            for edge in self.tree.traverse(root) {
                match edge {
                    xot::NodeEdge::Start(node) => {
                        let (child, element) = if let Some(element) = self.tree.element(node) {
                            let (name, namespace) = self.tree.name_ns_str(element.name());
                            if !namespace.is_empty() {
                                return None;
                            }
                            let line = self
                                .tree
                                .attributes(node)
                                .iter()
                                .find_map(|(name, value)| {
                                    let (local, namespace) = self.tree.name_ns_str(name);
                                    (namespace.is_empty() && local == line_attribute)
                                        .then_some(value)
                                })?
                                .parse()
                                .ok()?;
                            let child = unsafe {
                                ffi::xmlNewDocNode(
                                    doc,
                                    std::ptr::null_mut(),
                                    dom::cstr(name.as_bytes()).as_ptr(),
                                    std::ptr::null(),
                                )
                            };
                            if !child.is_null() {
                                unsafe { ffi::php_dom_shim_node_set_line(child, line) };
                            }
                            (child, true)
                        } else {
                            let text = self.tree.text_str(node)?;
                            (
                                unsafe {
                                    ffi::xmlNewDocTextLen(
                                        doc,
                                        text.as_ptr(),
                                        text.len().try_into().ok()?,
                                    )
                                },
                                false,
                            )
                        };
                        if child.is_null() {
                            return None;
                        }
                        let inserted = unsafe { ffi::xmlAddChild(parent, child) };
                        if inserted.is_null() {
                            unsafe { ffi::xmlFreeNode(child) };
                            return None;
                        }
                        if element {
                            for (name, value) in self.tree.attributes(node).iter() {
                                let (local, namespace) = self.tree.name_ns_str(name);
                                if namespace.is_empty() && local == line_attribute {
                                    continue;
                                }
                                if !namespace.is_empty()
                                    || unsafe {
                                        ffi::xmlNewProp(
                                            inserted,
                                            dom::cstr(local.as_bytes()).as_ptr(),
                                            dom::cstr(value.as_bytes()).as_ptr(),
                                        )
                                    }
                                    .is_null()
                                {
                                    return None;
                                }
                            }
                            parent = inserted;
                        }
                    }
                    xot::NodeEdge::End(node) if self.tree.element(node).is_some() => {
                        parent = dom::node_parent(parent);
                    }
                    _ => {}
                }
            }
        }
        Some(())
    }
}

fn escape_xml(output: &mut String, text: &str, attribute: bool, escape_non_ascii: bool) {
    use std::fmt::Write;

    for ch in text.chars() {
        match ch {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '\r' => output.push_str("&#13;"),
            '"' if attribute => output.push_str("&quot;"),
            '\t' if attribute => output.push_str("&#9;"),
            '\n' if attribute => output.push_str("&#10;"),
            ch if escape_non_ascii && !ch.is_ascii() => {
                let _ = write!(output, "&#x{:X};", u32::from(ch));
            }
            _ => output.push(ch),
        }
    }
}

fn encode_xml(xml: &str, max: u32) -> Vec<u8> {
    use std::io::Write;
    let mut bytes = Vec::with_capacity(xml.len());
    for ch in xml.chars() {
        let codepoint = u32::from(ch);
        if codepoint <= max {
            bytes.push(codepoint as u8);
        } else {
            let _ = write!(bytes, "&#{codepoint};");
        }
    }
    bytes
}

// Xee can copy a literal element any number of times. Carry its line
// through execution as a private attribute, which both output paths strip.
fn mark_element_lines(sheet: &mut Document, lines: HashMap<NodeId, u16>) -> String {
    let used: HashSet<_> = lines
        .keys()
        .flat_map(|&node| sheet.attributes(node))
        .map(|attr| attr.name.as_str())
        .collect();
    let name = (0..)
        .map(|index| format!("php-rs-source-line-{index}"))
        .find(|name| !used.contains(name.as_str()))
        .unwrap();
    for (node, line) in lines {
        sheet.set_attribute(node, &name, &line.to_string());
    }
    name
}

fn literal_element_lines(doc: ffi::xmlDocPtr, sheet: &Document) -> Option<HashMap<NodeId, u16>> {
    let top = doc.cast();
    let mut node = dom::node_children(top);
    let mut elements = sheet
        .descendants(sheet.root())
        .filter(|&node| matches!(sheet.node(node).kind, NodeKind::Element { .. }));
    let mut lines = HashMap::new();
    while !node.is_null() {
        if dom::node_type(node) == dom::XML_ELEMENT_NODE {
            let parsed = elements.next()?;
            if sheet.node_name(parsed)?.as_bytes() != dom::node_name_bytes(node)
                || sheet.node_namespace(parsed).map(str::as_bytes)
                    != dom::node_ns_href(node).as_deref()
            {
                return None;
            }
            if sheet.node_namespace(parsed).is_none() {
                let line = unsafe { ffi::php_dom_shim_node_line(node) }
                    .try_into()
                    .ok()?;
                lines.insert(parsed, line);
            }
        }
        node = dom::next_in_tree_order(node, top);
    }
    elements.next().is_none().then_some(lines)
}

fn included_element_lines(sheet: &Document, text: &str) -> Option<HashMap<NodeId, u16>> {
    use xmlparser::{ElementEnd, Token, Tokenizer};

    let mut elements = sheet
        .descendants(sheet.root())
        .filter(|&node| matches!(sheet.node(node).kind, NodeKind::Element { .. }));
    let mut lines = HashMap::new();
    let mut line = 1u16;
    let mut offset = 0;
    // libxml records the line at the end of the opening tag, including
    // any continuation lines occupied by attributes. Only LF advances
    // libxml's counter, so a bare CR does not change getLineNo().
    for token in Tokenizer::from(text) {
        if let Token::ElementEnd {
            end: ElementEnd::Open | ElementEnd::Empty,
            span,
        } = token.ok()?
        {
            let node = elements.next()?;
            line += text.as_bytes()[offset..span.end()]
                .iter()
                .filter(|&&b| b == b'\n')
                .count() as u16;
            offset = span.end();
            if sheet.node_namespace(node).is_none() {
                lines.insert(node, line);
            }
        }
    }
    elements.next().is_none().then_some(lines)
}

fn xml_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

fn has_instruction_content(sheet: &xmloxide::Document, node: xmloxide::NodeId) -> bool {
    sheet
        .children(node)
        .any(|child| match &sheet.node(child).kind {
            NodeKind::Comment { .. } => false,
            NodeKind::Text { content } => !content.bytes().all(xml_space),
            _ => true,
        })
}

fn child_path(path: &str) -> bool {
    path.trim()
        .split('/')
        .all(|step| step == "*" || crate::builtins::xml_names::ncname(step.as_bytes()))
}

fn valid_choice(sheet: &Document, node: NodeId) -> bool {
    let mut has_when = false;
    let mut has_otherwise = false;
    for child in sheet.children(node) {
        match &sheet.node(child).kind {
            NodeKind::Comment { .. } => {}
            NodeKind::Text { content } if content.bytes().all(xml_space) => {}
            NodeKind::Element {
                name, namespace, ..
            } if namespace.as_deref() == Some(XSL) => match name.as_str() {
                "when" if !has_otherwise => has_when = true,
                "otherwise" if has_when && !has_otherwise => has_otherwise = true,
                _ => return false,
            },
            _ => return false,
        }
    }
    has_when
}

// Node-set truth and string comparisons have the same semantics in XPath
// 1.0 and Xee for these untyped paths. Keep numeric coercions and arbitrary
// expressions on the compatibility path.
fn condition(expression: &str) -> bool {
    let expression = expression.trim();
    let expression = expression
        .strip_prefix("not(")
        .and_then(|argument| argument.strip_suffix(')'))
        .unwrap_or(expression)
        .trim();
    if let Some((path, literal)) = expression.split_once('=') {
        let path = path.strip_suffix('!').unwrap_or(path);
        simple_path(path) && xpath_string_literal(literal).is_some()
    } else {
        simple_path(expression) || matches!(expression, "true()" | "false()")
    }
}

/// Keep doubled braces literal and give each path XPath 1.0's string
/// conversion, which reads only the first node in document order.
fn lower_attribute_template(mut input: &str) -> Option<(String, usize)> {
    let mut output = String::new();
    let mut expressions = 0;
    while let Some(index) = input.find(['{', '}']) {
        output.push_str(&input[..index]);
        input = &input[index..];
        if input.starts_with("{{") || input.starts_with("}}") {
            output.push_str(&input[..2]);
            input = &input[2..];
            continue;
        }
        let (path, rest) = input.strip_prefix('{')?.split_once('}')?;
        if !simple_path(path) {
            return None;
        }
        output.push_str("{(");
        output.push_str(path);
        output.push_str(")[1]}");
        expressions += 1;
        input = rest;
    }
    output.push_str(input);
    Some((output, expressions))
}

// Paths here are node selections, with XPath 1.0 and 3.1 sharing the same
// semantics. Functions, predicates, variables and external resources use
// the existing engine until their compatibility rules are implemented.
fn simple_path(path: &str) -> bool {
    let path = path.trim();
    !path.is_empty()
        && path.split('/').enumerate().all(|(i, step)| {
            if step.is_empty() {
                return i == 0;
            }
            let name = step.strip_prefix('@').unwrap_or(step);
            matches!(step, "." | "..")
                || name == "*"
                || crate::builtins::xml_names::ncname(name.as_bytes())
        })
}

fn xml(doc: ffi::xmlDocPtr) -> Option<Vec<u8>> {
    if doc.is_null()
        || dom::node_type(doc.cast()) != dom::XML_DOCUMENT_NODE
        || !unsafe { ffi::php_dom_shim_doc_int_subset(doc) }.is_null()
    {
        return None;
    }
    let top = doc.cast();
    let mut node = dom::node_children(top);
    let mut nodes = 0usize;
    let mut bytes = 0usize;
    while !node.is_null() {
        nodes += 1;
        if nodes > MAX_TREE_NODES {
            return None;
        }
        if matches!(
            dom::node_type(node),
            dom::XML_TEXT_NODE
                | dom::XML_CDATA_SECTION_NODE
                | dom::XML_COMMENT_NODE
                | dom::XML_PI_NODE
        ) {
            let content = unsafe { ffi::php_dom_shim_node_content(node) };
            if !content.is_null() {
                bytes =
                    bytes.checked_add(unsafe { libc::strnlen(content.cast(), MAX_INPUT_BYTES) })?;
                if bytes >= MAX_INPUT_BYTES {
                    return None;
                }
            }
        }
        node = dom::next_in_tree_order(node, top);
    }
    dom::serialize::dump_doc(doc, ffi::XML_SAVE_AS_XML, false, Some(b"UTF-8"))
}

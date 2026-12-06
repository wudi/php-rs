//! Minimal docblock scanning. Only the tags the server uses are parsed, and
//! malformed input is ignored rather than reported.

use std::borrow::Cow;
use std::iter::Peekable;

#[derive(Clone, Debug, Default)]
pub struct DocBlock {
    pub templates: Vec<String>,
    pub template_variance: Vec<Variance>,
    pub template_bounds: Vec<(String, String)>,
    pub mixins: Vec<String>,
    pub extends: Vec<String>,
    pub implements: Vec<String>,
    pub uses: Vec<String>,
    pub params: Vec<DocParam>,
    param_out: Vec<(u8, DocParam)>,
    pub(super) assertions: Vec<DocAssertion>,
    pub return_type: Option<String>,
    pub phpstan_return: Option<String>,
    pub psalm_return: Option<String>,
    pub throws: Vec<String>,
    pub var: Option<String>,
}

impl DocBlock {
    pub(super) fn output_param(&self, name: &str) -> Option<&DocParam> {
        self.param_out
            .iter()
            .filter(|(_, param)| param.name == name)
            .max_by_key(|(priority, _)| *priority)
            .map(|(_, param)| param)
    }

    pub(super) fn return_annotations(&self) -> impl Iterator<Item = (bool, &str)> {
        self.phpstan_return
            .as_deref()
            .into_iter()
            .chain(self.psalm_return.as_deref())
            .map(|ty| (true, ty))
            .chain(self.return_type.as_deref().map(|ty| (false, ty)))
    }
}

pub(super) fn return_depends_on_call(doc: &str) -> bool {
    doc.contains("@template")
        || doc.contains("@phpstan-template")
        || doc.contains("@psalm-template")
        || doc.contains("@phpstan-return")
        || doc.contains("@psalm-return")
        || ((doc.contains("key-of<") || doc.contains("value-of<") || doc.contains('['))
            && doc.lines().any(|line| {
                line.trim_start()
                    .strip_prefix("@return ")
                    .is_some_and(super::types::has_doc_projection)
            }))
        || (doc.contains("@return") && doc.contains(" is ") && doc.contains('?'))
}

#[derive(Clone, Copy, Debug)]
pub enum Variance {
    Invariant,
    Covariant,
    Contravariant,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct DocParam {
    pub type_text: String,
    /// without the `$`
    pub name: String,
    pub description: String,
}

#[derive(Clone, Debug)]
pub(super) struct DocAssertion {
    pub param: DocParam,
    pub outcome: Option<bool>,
    pub negated: bool,
    pub one_sided: bool,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub(super) enum AssertedMember {
    Property(String),
    Getter(String),
}

impl DocAssertion {
    pub(super) fn member(&self) -> Option<AssertedMember> {
        let name = self.param.name.strip_prefix("this->")?;
        match name.strip_suffix("()") {
            Some(name) if identifier(name) => {
                Some(AssertedMember::Getter(name.to_ascii_lowercase()))
            }
            None if identifier(name) => Some(AssertedMember::Property(name.to_owned())),
            _ => None,
        }
    }
}

fn identifier(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80)
}

pub(super) enum TypeAlias<'a> {
    Local(Cow<'a, str>),
    Imported { name: &'a str, class: &'a str },
}

pub(super) fn has_type_aliases(doc: &str) -> bool {
    [
        "@phpstan-type",
        "@psalm-type",
        "@phpstan-import-type",
        "@psalm-import-type",
    ]
    .iter()
    .any(|tag| doc.contains(tag))
}

pub(super) fn mentions_type_alias(doc: &str, text: &str) -> bool {
    let found = std::cell::Cell::new(false);
    replace_type_names(text, |name| {
        if !found.get() && type_alias(doc, name).is_some() {
            found.set(true);
        }
        None
    });
    found.get()
}

/// Looks up a class-scoped alias. PHPStan annotations take precedence, as
/// they do for parameter and return annotations. Conflicts at the same
/// priority remain unresolved.
pub(super) fn type_alias<'a>(doc: &'a str, target: &str) -> Option<Option<TypeAlias<'a>>> {
    let mut lines = doc.lines().map(str::trim).peekable();
    let mut result = None;
    let mut priority = 0;
    while let Some(line) = lines.next() {
        let Some((tag, tail)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let (rank, imported) = match tag {
            "@phpstan-type" => (2, false),
            "@psalm-type" => (1, false),
            "@phpstan-import-type" => (2, true),
            "@psalm-import-type" => (1, true),
            _ => continue,
        };
        if rank < priority {
            continue;
        }
        let tail = tail.trim_start();
        let alias = if imported {
            let mut words = tail.split_whitespace();
            let (Some(name), Some("from"), Some(class)) =
                (words.next(), words.next(), words.next())
            else {
                continue;
            };
            let local = match (words.next(), words.next(), words.next()) {
                (None, None, None) => name,
                (Some("as"), Some(local), None) => local,
                _ => continue,
            };
            if local != target {
                continue;
            }
            TypeAlias::Imported { name, class }
        } else {
            let Some(end) = tail.find(|ch: char| ch.is_whitespace() || ch == '=') else {
                continue;
            };
            if &tail[..end] != target {
                continue;
            }
            let body = tail[end..].trim_start();
            let body = body.strip_prefix('=').unwrap_or(body).trim_start();
            let Some(body) = continued_type(body, &mut lines, |_, _| {}) else {
                continue;
            };
            TypeAlias::Local(body)
        };
        result = Some((priority != rank).then_some(alias));
        priority = rank;
    }
    result
}

pub(super) fn has_receiver_assertions(doc: &str) -> bool {
    doc.contains("@phpstan-assert") && doc.contains("$this->")
}

pub(super) fn has_call_effects(doc: &str) -> bool {
    doc.contains("param-out") || doc.contains("@phpstan-assert")
}

pub fn parse(doc: &str) -> DocBlock {
    let mut block = DocBlock::default();
    let mut param_priorities = smallvec::SmallVec::<[u8; 8]>::new();
    let mut lines = doc
        .lines()
        .map(|line| line.trim().trim_start_matches('*').trim())
        .peekable();
    while let Some(line) = lines.next() {
        let Some(rest) = line.strip_prefix('@') else {
            continue;
        };
        let (tag, rest) = match rest.find(char::is_whitespace) {
            Some(i) => (&rest[..i], rest[i..].trim()),
            None => (rest, ""),
        };
        let tag = match tag
            .strip_prefix("phpstan-")
            .or_else(|| tag.strip_prefix("psalm-"))
        {
            Some(
                tag @ ("template"
                | "template-covariant"
                | "template-contravariant"
                | "template-extends"
                | "template-implements"
                | "template-use"
                | "extends"
                | "implements"
                | "use"),
            ) => tag,
            _ => tag,
        };
        match tag {
            "template" | "template-covariant" | "template-contravariant" => {
                let mut words = rest.splitn(2, char::is_whitespace);
                if let Some(name) = words.next().filter(|name| !name.is_empty()) {
                    if !block.templates.iter().any(|template| template == name) {
                        block.templates.push(name.to_owned());
                        block.template_variance.push(match tag {
                            "template-covariant" => Variance::Covariant,
                            "template-contravariant" => Variance::Contravariant,
                            _ => Variance::Invariant,
                        });
                    }
                    if let Some((keyword, bound)) = words
                        .next()
                        .and_then(|tail| tail.trim().split_once(char::is_whitespace))
                        && matches!(keyword, "of" | "as")
                    {
                        let (bound, _) = take_type(bound.trim_start());
                        if !bound.is_empty()
                            && !block.template_bounds.iter().any(|(key, _)| key == name)
                        {
                            block.template_bounds.push((name.to_owned(), bound));
                        }
                    }
                }
            }
            "mixin" => block.mixins.push(take_type(rest).0),
            "extends" | "template-extends" => block.extends.push(take_type(rest).0),
            "implements" | "template-implements" => block.implements.push(take_type(rest).0),
            "use" | "template-use" => block.uses.push(take_type(rest).0),
            "param" | "psalm-param" | "phpstan-param" => {
                if let Some(param) = parse_param(rest) {
                    let priority = match tag {
                        "phpstan-param" => 2,
                        "psalm-param" => 1,
                        _ => 0,
                    };
                    if let Some(index) = block
                        .params
                        .iter()
                        .position(|other| other.name == param.name)
                    {
                        let existing = &mut block.params[index];
                        if priority > param_priorities[index] && !param.type_text.is_empty() {
                            existing.type_text = param.type_text;
                            param_priorities[index] = priority;
                        }
                        if existing.description.is_empty() {
                            existing.description = param.description;
                        }
                    } else {
                        param_priorities.push(priority);
                        block.params.push(param);
                    }
                }
            }
            "param-out" | "psalm-param-out" | "phpstan-param-out" => {
                if let Some(param) = parse_param(rest) {
                    let priority = match tag {
                        "phpstan-param-out" => 2,
                        "psalm-param-out" => 1,
                        _ => 0,
                    };
                    block.param_out.push((priority, param));
                }
            }
            "phpstan-assert" | "phpstan-assert-if-true" | "phpstan-assert-if-false" => {
                let outcome = match tag {
                    "phpstan-assert-if-true" => Some(true),
                    "phpstan-assert-if-false" => Some(false),
                    _ => None,
                };
                let negated = rest.starts_with('!');
                let rest = rest.strip_prefix('!').unwrap_or(rest);
                let one_sided = rest.starts_with('=');
                let rest = rest.strip_prefix('=').unwrap_or(rest);
                if let Some(param) = parse_param(rest)
                    && !param.type_text.is_empty()
                {
                    let assertion = DocAssertion {
                        param,
                        outcome,
                        negated,
                        one_sided,
                    };
                    if identifier(&assertion.param.name) || assertion.member().is_some() {
                        block.assertions.push(assertion);
                    }
                }
            }
            "return" | "phpstan-return" | "psalm-return" => {
                let slot = match tag {
                    "phpstan-return" => &mut block.phpstan_return,
                    "psalm-return" => &mut block.psalm_return,
                    _ => &mut block.return_type,
                };
                if let Some(ty) = continued_type(rest, &mut lines, |_, _| {}) {
                    *slot = Some(ty.into_owned());
                }
            }
            "throws" | "phpstan-throws" | "psalm-throws" => {
                let (ty, _) = take_type(rest);
                if !ty.is_empty() {
                    block.throws.push(ty);
                }
            }
            "var" => block.var = Some(take_type(rest).0),
            _ => {}
        }
    }
    block
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub(crate) struct DocMethod {
    pub name: String,
    pub is_static: bool,
    pub return_type: String,
    pub params: Vec<super::ParamInfo>,
    pub detail: String,
    pub description: String,
}

impl DocMethod {
    pub(super) fn render_detail(&self) -> String {
        let prefix = if self.is_static { "static " } else { "" };
        let parameters = self
            .params
            .iter()
            .map(param_info_text)
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "{prefix}function {}({parameters}): {}",
            self.name, self.return_type
        )
    }
}

pub(crate) fn param_info_text(param: &super::ParamInfo) -> String {
    let mut text = String::new();
    if let Some(ty) = &param.type_text {
        text.push_str(ty);
        text.push(' ');
    }
    if param.by_ref {
        text.push('&');
    }
    if param.variadic {
        text.push_str("...");
    }
    text.push('$');
    text.push_str(&param.name);
    if let Some(default) = &param.default {
        text.push_str(" = ");
        text.push_str(default);
    }
    text
}

/// Rewrites only type identifiers, keeping callable syntax, shape keys,
/// quoted literals and qualified names as written.
pub(super) fn replace_type_names(
    text: &str,
    resolve: impl Fn(&str) -> Option<(String, bool)>,
) -> Option<String> {
    let bytes = text.as_bytes();
    let name_byte =
        |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-') || byte >= 0x80;
    let mut input = 0;
    let mut printed = 0;
    let mut output = String::new();
    while let Some(&byte) = bytes.get(input) {
        let start = input;
        input += 1;
        if matches!(byte, b'\'' | b'"') {
            while let Some(&next) = bytes.get(input) {
                input += 1;
                if next == byte {
                    break;
                }
                if next == b'\\' && input < bytes.len() {
                    input += 1;
                }
            }
            continue;
        }
        if !name_byte(byte) {
            continue;
        }
        while bytes.get(input).is_some_and(|&next| name_byte(next)) {
            input += 1;
        }
        let before = &text[..start];
        let after = text[input..].trim_start();
        let shape_key = before.trim_end().ends_with(['{', ','])
            && after
                .strip_prefix('?')
                .unwrap_or(after)
                .trim_start()
                .starts_with(':');
        if before.ends_with(['\\', '$'])
            || before.ends_with("::")
            || after.starts_with('\\')
            || after.starts_with("::")
            || shape_key
        {
            continue;
        }
        if let Some((replacement, composite)) = resolve(&text[start..input]) {
            output.push_str(&text[printed..start]);
            if composite
                && (before.trim_end().ends_with(['?', '&']) || after.starts_with(['[', '&']))
            {
                output.push('(');
                output.push_str(&replacement);
                output.push(')');
            } else {
                output.push_str(&replacement);
            }
            printed = input;
        }
    }
    if printed == 0 {
        return None;
    }
    output.push_str(&text[printed..]);
    Some(output)
}

fn member_lines(doc: &str) -> impl Iterator<Item = &str> {
    doc.strip_prefix("/**")
        .and_then(|doc| doc.strip_suffix("*/"))
        .into_iter()
        .flat_map(str::lines)
        .map(|line| line.trim().trim_start_matches('*').trim())
}

fn split_tag(line: &str) -> Option<(&str, &str)> {
    let (tag, rest) = line.split_once(char::is_whitespace)?;
    Some((tag, rest.trim_start()))
}

fn member_tags(doc: &str) -> impl Iterator<Item = (&str, &str)> {
    member_lines(doc).filter_map(split_tag)
}

/// Byte offsets of a function parameter's name, excluding the dollar sign.
pub(crate) fn parameter_name_offsets(doc: &str, name: &str) -> Vec<usize> {
    use super::types::{conditional_parts, generic_parts, split_top};

    let mut offsets = Vec::new();
    let offset_of = |part: &str| part.as_ptr() as usize - doc.as_ptr() as usize;
    let mut lines = member_lines(doc).peekable();
    while let Some(line) = lines.next() {
        let Some((tag, rest)) = split_tag(line) else {
            continue;
        };
        match tag {
            "@param"
            | "@phpstan-param"
            | "@psalm-param"
            | "@param-out"
            | "@phpstan-param-out"
            | "@psalm-param-out"
            | "@phpstan-assert"
            | "@phpstan-assert-if-true"
            | "@phpstan-assert-if-false"
            | "@psalm-assert"
            | "@psalm-assert-if-true"
            | "@psalm-assert-if-false" => {
                let assertion = tag.contains("-assert");
                let rest = if assertion {
                    let rest = rest.strip_prefix('!').unwrap_or(rest);
                    rest.strip_prefix('=').unwrap_or(rest)
                } else {
                    rest
                };
                if let Some((param, offset)) = parse_named_type(rest)
                    && (param.name == name
                        || assertion
                            && param
                                .name
                                .strip_prefix(name)
                                .is_some_and(|tail| tail.starts_with("->")))
                {
                    offsets.push(offset_of(rest) + offset + 1);
                }
            }
            "@return" | "@phpstan-return" | "@psalm-return" => {
                let mut origins = smallvec::SmallVec::<[(usize, usize); 4]>::new();
                origins.push((0, offset_of(rest)));
                let Some(annotation) = continued_type(rest, &mut lines, |at, raw| {
                    origins.push((at, offset_of(raw)));
                }) else {
                    continue;
                };
                let mut pending = vec![annotation.as_ref()];
                while let Some(ty) = pending.pop() {
                    let ty = ty.trim();
                    if !ty.contains(" is ") {
                        continue;
                    }
                    if let Some((subject, _, _, yes, no)) = conditional_parts(ty) {
                        if let Some(parameter) = subject.strip_prefix('$')
                            && parameter == name
                        {
                            let offset = parameter.as_ptr() as usize - annotation.as_ptr() as usize;
                            let (joined, source) =
                                origins[origins.partition_point(|(at, _)| *at <= offset) - 1];
                            offsets.push(source + offset - joined);
                        }
                        pending.extend([no, yes]);
                    } else if let Some(parts) = split_top(ty, '|') {
                        pending.extend(parts);
                    } else if let Some(inner) = ty.strip_prefix('?') {
                        pending.push(inner);
                    } else if let Some(inner) =
                        ty.strip_prefix('(').and_then(|ty| ty.strip_suffix(')'))
                        && top_level(ty).nth(1) == Some((ty.len() - 1, b')'))
                    {
                        pending.push(inner);
                    } else if let Some((_, arguments)) = generic_parts(ty) {
                        pending
                            .extend(split_top(arguments, ',').unwrap_or_else(|| vec![arguments]));
                    }
                }
            }
            _ => {}
        }
    }
    offsets
}

pub(crate) enum NativeAnnotationKind {
    Param(String),
    Return,
    Var(Option<String>),
}

pub(crate) struct NativeAnnotation<'a> {
    pub kind: NativeAnnotationKind,
    pub tag: &'a str,
    pub ty: &'a str,
    pub offset: usize,
}

/// Types claimed by declaration-level tags, with source offsets when passed
/// a raw doc comment. Tool-specific tags remain separately addressable.
pub(crate) fn native_annotations(doc: &str) -> impl Iterator<Item = NativeAnnotation<'_>> {
    let body = doc
        .strip_prefix("/**")
        .and_then(|text| text.strip_suffix("*/"))
        .unwrap_or(doc);
    body.lines().filter_map(move |line| {
        let line = line.trim_start().trim_start_matches('*').trim_start();
        let (tag, rest) = line.split_once(char::is_whitespace)?;
        let rest = rest.trim_start();
        let (_, end) = take_type(rest);
        let mut ty = rest[..end].trim_end();
        if ty.is_empty() || rest[end..].trim_start().starts_with(['|', '&']) {
            return None;
        }
        let kind = match tag {
            "@param" | "@phpstan-param" | "@psalm-param" => {
                let param = parse_param(rest)?;
                if ty.ends_with("):") && param.type_text.len() > ty.len() {
                    let tail = rest[end..].trim_start();
                    let (_, return_end) = take_type(tail);
                    let end = tail.as_ptr() as usize - rest.as_ptr() as usize + return_end;
                    ty = &rest[..end];
                }
                NativeAnnotationKind::Param(param.name)
            }
            "@return" | "@phpstan-return" | "@psalm-return" => NativeAnnotationKind::Return,
            "@var" | "@phpstan-var" | "@psalm-var" => {
                let name = rest[end..]
                    .split_whitespace()
                    .next()
                    .and_then(|word| word.strip_prefix('$'))
                    .map(str::to_owned);
                NativeAnnotationKind::Var(name)
            }
            _ => return None,
        };
        Some(NativeAnnotation {
            kind,
            tag,
            ty,
            offset: ty.as_ptr() as usize - doc.as_ptr() as usize,
        })
    })
}

/// Readable properties and the byte offsets of their names in the raw comment.
pub fn readable_properties(doc: &str) -> impl Iterator<Item = (DocParam, usize)> + '_ {
    member_tags(doc).filter_map(move |(tag, rest)| {
        if !matches!(tag, "@property" | "@property-read") {
            return None;
        }
        let (param, offset) = parse_named_type(rest)?;
        Some((
            param,
            rest.as_ptr() as usize - doc.as_ptr() as usize + offset,
        ))
    })
}

pub(crate) fn methods(doc: &str) -> impl Iterator<Item = (DocMethod, usize)> + '_ {
    member_tags(doc).filter_map(move |(tag, rest)| {
        if tag != "@method" {
            return None;
        }
        let (method, offset) = parse_method(rest)?;
        Some((
            method,
            rest.as_ptr() as usize - doc.as_ptr() as usize + offset,
        ))
    })
}

fn is_identifier(name: &str) -> bool {
    let byte_ok = |byte: u8| byte == b'_' || byte.is_ascii_alphabetic() || byte >= 0x80;
    name.as_bytes().first().copied().is_some_and(byte_ok)
        && name
            .bytes()
            .all(|byte| byte_ok(byte) || byte.is_ascii_digit())
}

/// Delimiters at the outer level, including the ends of balanced groups.
pub(super) fn top_level(text: &str) -> impl Iterator<Item = (usize, u8)> + '_ {
    let mut stack = smallvec::SmallVec::<[u8; 8]>::new();
    let mut quote = None;
    let mut escaped = false;
    text.bytes().enumerate().filter(move |&(_, byte)| {
        if let Some(delimiter) = quote {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == delimiter {
                quote = None;
            }
            return false;
        }
        let at_top = stack.is_empty();
        match byte {
            b'\'' | b'"' => quote = Some(byte),
            b'(' => stack.push(b')'),
            b'<' => stack.push(b'>'),
            b'[' => stack.push(b']'),
            b'{' => stack.push(b'}'),
            _ if stack.last() == Some(&byte) => {
                stack.pop();
                return stack.is_empty();
            }
            _ => {}
        }
        at_top
    })
}

/// Locate the method's parameter list, skipping grouped or callable return types.
fn method_parens(text: &str) -> Option<(usize, usize)> {
    let mut begin = None;
    for (index, byte) in top_level(text) {
        match byte {
            b'(' => begin = Some(index),
            b')' if let Some(open) = begin.take() => {
                let name = text[..open]
                    .split_whitespace()
                    .next_back()
                    .unwrap_or_default();
                let trail = text[index + 1..].trim_start();
                if is_identifier(name)
                    && !trail.starts_with([':', '|', '&', '[', '<'])
                    && (trail.is_empty() || text.as_bytes()[index + 1].is_ascii_whitespace())
                {
                    return Some((open, index));
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_method(rest: &str) -> Option<(DocMethod, usize)> {
    let (open, close) = method_parens(rest)?;
    let head = rest[..open].trim_end();
    let name = head.split_whitespace().next_back()?;
    let offset = head.len() - name.len();
    let mut return_type = head[..offset].trim();
    let is_static = return_type
        .split_once(char::is_whitespace)
        .is_some_and(|(prefix, _)| prefix == "static");
    if is_static {
        return_type = return_type["static".len()..].trim_start();
    }
    let parameters = rest[open + 1..close].trim();
    let mut params = Vec::new();
    let mut start = 0;
    for end in top_level(parameters)
        .filter_map(|(offset, byte)| (byte == b',').then_some(offset))
        .chain([parameters.len()])
    {
        let param = parameters[start..end].trim();
        if !param.is_empty() {
            params.push(method_param(param)?);
        }
        start = end + 1;
    }
    let return_type = if return_type.is_empty() {
        "void"
    } else {
        return_type
    };
    Some((
        DocMethod {
            name: name.to_owned(),
            is_static,
            return_type: return_type.to_owned(),
            params,
            detail: format!(
                "{}function {name}({parameters}): {return_type}",
                if is_static { "static " } else { "" },
            ),
            description: rest[close + 1..].trim().to_owned(),
        },
        offset,
    ))
}

fn method_param(param: &str) -> Option<super::ParamInfo> {
    let equals = top_level(param).find_map(|(offset, byte)| (byte == b'=').then_some(offset));
    let declaration = &param[..equals.unwrap_or(param.len())];
    let default = equals.map(|offset| param[offset + 1..].trim().to_owned());
    let (modifiers, name) = declaration.trim_end().rsplit_once('$')?;
    if !is_identifier(name) {
        return None;
    }
    let mut ty = modifiers.trim_end();
    let variadic = ty.ends_with("...");
    if variadic {
        ty = ty[..ty.len() - 3].trim_end();
    }
    let by_ref = ty.ends_with('&');
    if by_ref {
        ty = ty[..ty.len() - 1].trim_end();
    }
    Some(super::ParamInfo {
        name_range: None,
        name: name.to_owned(),
        type_text: (!ty.is_empty()).then(|| ty.to_owned()),
        default,
        by_ref,
        variadic,
    })
}

fn parse_param(rest: &str) -> Option<DocParam> {
    parse_named_type(rest).map(|(param, _)| param)
}

fn parse_named_type(rest: &str) -> Option<(DocParam, usize)> {
    let (type_text, end) = take_type(rest);
    let tail = rest[end..].trim_start();
    let mut words = tail.splitn(2, char::is_whitespace);
    let name = words
        .next()?
        .trim_start_matches('&')
        .trim_start_matches("...")
        .strip_prefix('$')?;
    if name.is_empty() {
        return None;
    }
    let offset = name.as_ptr() as usize - rest.as_ptr() as usize - 1;
    Some((
        DocParam {
            type_text,
            name: name.to_owned(),
            description: words.next().unwrap_or("").trim().to_owned(),
        },
        offset,
    ))
}

/// Consumes the leading type expression, which may contain spaces inside
/// generics or callable signatures.
fn take_type(rest: &str) -> (String, usize) {
    let (end, _) = type_extent(rest);
    (rest[..end].trim().to_owned(), end)
}

fn continued_type<'a>(
    first: &'a str,
    lines: &mut Peekable<impl Iterator<Item = &'a str>>,
    mut continuation: impl FnMut(usize, &'a str),
) -> Option<Cow<'a, str>> {
    let mut body = Cow::Borrowed(first);
    let (end, depth) = loop {
        let extent = type_extent(&body);
        if extent.1 <= 0 || lines.peek().is_none_or(|line| line.starts_with('@')) {
            break extent;
        }
        let text = body.to_mut();
        text.push(' ');
        let raw = lines.next().expect("peeked type continuation");
        continuation(text.len(), raw);
        text.push_str(raw);
    };
    if depth != 0 || end == 0 {
        return None;
    }
    Some(match body {
        Cow::Borrowed(text) => Cow::Borrowed(&text[..end]),
        Cow::Owned(mut text) => {
            text.truncate(end);
            Cow::Owned(text)
        }
    })
}

fn type_extent(rest: &str) -> (usize, i32) {
    let callable = rest
        .strip_prefix('?')
        .unwrap_or(rest)
        .split_once('(')
        .is_some_and(|(head, _)| matches!(head, "callable" | "Closure" | "\\Closure"));
    let mut depth = 0i32;
    let mut end = rest.len();
    let mut return_separator = false;
    let mut quote = None;
    let mut escaped = false;
    for (i, byte) in rest.bytes().enumerate() {
        if let Some(delimiter) = quote {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == delimiter {
                quote = None;
            }
            continue;
        }
        if matches!(byte, b'\'' | b'"') {
            quote = Some(byte);
            continue;
        }
        if matches!(byte, b' ' | b'\t') && depth <= 0 {
            if return_separator {
                continue;
            }
            end = i;
            break;
        }
        return_separator = callable && byte == b':' && depth == 0 && rest[..i].ends_with(')');
        match byte {
            b'<' | b'(' | b'{' | b'[' => depth += 1,
            b'>' | b')' | b'}' | b']' => depth -= 1,
            _ => {}
        }
    }
    (end, depth)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiline_return_types_keep_parameter_source_offsets() {
        let doc = concat!(
            "/**\r\n",
            " * @phpstan-return static<\r\n",
            " *     ($option is (array|string) ? int : string),\r\n",
            " *     static<($option is false ? int : string)>\r\n",
            " * > Description.\r\n",
            " * @psalm-return array<\r\n",
            " * @param bool $option\r\n",
            " */",
        );
        let block = parse(doc);
        assert_eq!(
            block.phpstan_return.as_deref(),
            Some(
                "static< ($option is (array|string) ? int : string), static<($option is false ? int : string)> >"
            )
        );
        assert!(block.psalm_return.is_none());
        assert_eq!(block.params[0].name, "option");
        let mut offsets = parameter_name_offsets(doc, "option");
        offsets.sort_unstable();
        assert_eq!(
            offsets,
            doc.match_indices("$option")
                .map(|(offset, _)| offset + 1)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn rename_offsets_follow_parameter_bindings_in_doc_tags() {
        let doc = concat!(
            "/**\r\n",
            " * @param-out int &$值 $值 prose\r\n",
            " * @psalm-param-out int $值\r\n",
            " * @phpstan-param-out int $值\r\n",
            " * @psalm-assert-if-false !null $值->get()\r\n",
            " * @phpstan-assert int $值2\r\n",
            " */",
        );
        let mut rewritten = doc.to_owned();
        let mut offsets = parameter_name_offsets(doc, "值");
        offsets.sort_unstable();
        for offset in offsets.into_iter().rev() {
            rewritten.replace_range(offset..offset + "值".len(), "value");
        }
        assert_eq!(
            rewritten,
            concat!(
                "/**\r\n",
                " * @param-out int &$value $值 prose\r\n",
                " * @psalm-param-out int $value\r\n",
                " * @phpstan-param-out int $value\r\n",
                " * @psalm-assert-if-false !null $value->get()\r\n",
                " * @phpstan-assert int $值2\r\n",
                " */",
            )
        );
    }

    #[test]
    fn parses_documented_methods_with_defaults_and_static_return_types() {
        let doc = r#"/**
 * @method static static build(array<string, int> $values = ['a,b)' => 1], string &...$args) Factory.
 * @method static fluent()
 * @method callable(int): string formatter()
 * @method reset()
 */"#;
        let methods: Vec<_> = methods(doc).collect();
        assert_eq!(methods.len(), 4);
        let (factory, offset) = &methods[0];
        assert_eq!(&doc[*offset..*offset + factory.name.len()], "build");
        assert!(factory.is_static);
        assert_eq!(factory.return_type, "static");
        assert_eq!(factory.description, "Factory.");
        assert_eq!(
            factory.params[0].type_text.as_deref(),
            Some("array<string, int>")
        );
        assert_eq!(factory.params[0].default.as_deref(), Some("['a,b)' => 1]"));
        assert!(factory.params[1].by_ref && factory.params[1].variadic);
        assert!(!methods[1].0.is_static);
        assert_eq!(methods[1].0.return_type, "static");
        assert_eq!(methods[2].0.return_type, "callable(int): string");
        assert_eq!(methods[3].0.return_type, "void");
    }

    #[test]
    fn params_with_generics() {
        let block =
            parse("/**\n * @param array<string, int> $map the map\n * @param ?Foo $foo\n */");
        assert_eq!(block.params.len(), 2);
        assert_eq!(block.params[0].type_text, "array<string, int>");
        assert_eq!(block.params[0].name, "map");
        assert_eq!(block.params[0].description, "the map");
        assert_eq!(block.params[1].type_text, "?Foo");
    }

    #[test]
    fn return_and_var() {
        let block = parse("* @return Foo|Bar when set\n* @var Baz[]");
        assert_eq!(block.return_type.as_deref(), Some("Foo|Bar"));
        assert_eq!(block.var.as_deref(), Some("Baz[]"));
    }

    #[test]
    fn ignores_other_tags() {
        let block = parse("@see RuntimeException");
        assert!(block.params.is_empty());
        assert!(block.return_type.is_none());
    }

    #[test]
    fn by_reference_and_variadic() {
        let block = parse("@param string &$ref\n@param int ...$rest");
        assert_eq!(block.params[0].name, "ref");
        assert_eq!(block.params[0].type_text, "string");
        assert_eq!(block.params[1].name, "rest");
    }
}

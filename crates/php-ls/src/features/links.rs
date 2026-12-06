//! Document links for static include paths and local PHPDoc references.

use std::borrow::Cow;
use std::ops::Range as Bytes;
use std::path::Path;
use std::sync::Arc;

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{DocumentLink, DocumentLinkParams, Range, request as r};
use php_ast::Span;
use php_lexer::{Token, TokenKind as K};
use php_parser::lit;

use crate::analysis::{FileAnalysis, TemplateSelectors};
use crate::features::{null, ok, params};
use crate::server::Server;

use super::embedded_echo::{ProjectedEcho, echo_close, projected_echo};

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    if request.method != r::DocumentLinkRequest::METHOD {
        return None;
    }
    let Some(input): Option<DocumentLinkParams> = params(request) else {
        return Some(null(request));
    };
    let Some(path) = server.path_for(&input.text_document.uri) else {
        return Some(ok(request, Vec::<DocumentLink>::new()));
    };
    let Some(document) = server.documents.get(&path) else {
        return Some(ok(request, Vec::<DocumentLink>::new()));
    };
    let Some(analysis) = server.analyses.get(&path) else {
        return Some(ok(request, Vec::<DocumentLink>::new()));
    };
    let base = path.parent().unwrap_or(Path::new(""));
    let mut links = Vec::new();
    let root = server
        .roots
        .iter()
        .filter(|root| path.starts_with(root))
        .max_by_key(|root| root.components().count())
        .map(|root| root.as_path());
    let configured_root = server
        .config
        .document_root
        .as_deref()
        .and_then(|configured| {
            if configured.is_absolute() {
                Some(configured.to_owned())
            } else {
                root.map(|root| root.join(configured))
            }
        });
    let candidates = include_paths(
        &document.text,
        analysis,
        &path,
        configured_root.as_deref().or(root),
    );
    let local = candidates
        .into_iter()
        .chain(see_paths(&document.text, analysis))
        .filter(|(_, value)| !value.is_empty() && !value.contains("://"))
        .map(|(span, value)| (span, base.join(&value), value));
    let html = html_paths(&document.text, analysis)
        .into_iter()
        .filter_map(|(span, value)| {
            let resource = value.split(['?', '#']).next()?;
            if resource.is_empty() || resource.starts_with("//") || resource.contains([':', '&']) {
                return None;
            }
            let target = if let Some(relative) = resource.strip_prefix('/') {
                configured_root.as_deref().or(root)?.join(relative)
            } else {
                base.join(resource)
            };
            Some((span, target, value))
        });
    for (span, target, value) in local.chain(html) {
        if !target.is_file() {
            continue;
        }
        let Some(target) = server.uri_for(&server.workspace_path(target)) else {
            continue;
        };
        links.push(DocumentLink {
            range: Range::new(
                document.position(span.start as usize),
                document.position(span.end as usize),
            ),
            target: Some(target),
            tooltip: Some(value),
            data: None,
        });
    }
    Some(ok(request, links))
}

/// Scan HTML tag attributes in the template projection. PHP is masked so
/// quotes or delimiters inside PHP cannot change the surrounding HTML state.
fn html_paths(text: &str, analysis: &FileAnalysis) -> Vec<(Span, String)> {
    scan_html(text, analysis, text.len(), None, None, None)
}

pub(super) enum HtmlCompletion {
    Tag(usize),
    CloseTag {
        start: usize,
        names: Vec<String>,
    },
    Style(usize),
    Script(usize),
    Value {
        start: usize,
        tag: String,
        attribute: String,
        quote: Option<u8>,
    },
    Attribute {
        start: usize,
        tag: String,
        seen: Vec<String>,
    },
}

pub(super) fn html_completion(
    text: &str,
    analysis: &FileAnalysis,
    offset: usize,
) -> Option<HtmlCompletion> {
    let mut context = None;
    scan_html(text, analysis, offset, Some(&mut context), None, None);
    context
}

pub(super) struct EmbeddedPrefix<'a> {
    pub text: Cow<'a, str>,
    pub fragment: &'a Token,
    pub offset: usize,
}

impl<'a> EmbeddedPrefix<'a> {
    /// The part of an identifier or value supplied before the written fragment.
    pub fn fixed_len(&self, prefix: &str) -> usize {
        prefix
            .len()
            .saturating_sub(self.offset - self.fragment.start)
    }

    /// Read the rest of a selector through known echoes up to its delimiter.
    pub fn selector_suffix(
        &self,
        text: &'a str,
        analysis: &FileAnalysis,
        stop: impl Fn(u8) -> bool,
    ) -> Option<(Cow<'a, str>, u8)> {
        let written = &text[self.offset..self.fragment.end];
        if let Some(end) = written.bytes().position(&stop) {
            return Some((Cow::Borrowed(&written[..end]), written.as_bytes()[end]));
        }
        let tokens = &analysis.tokens;
        let mut index = tokens.partition_point(|token| token.end <= self.fragment.end);
        let mut projected = written.to_owned();
        while let Some(token) = tokens.get(index) {
            let part = match token.kind {
                K::InlineHtml => Cow::Borrowed(&text[token.start..token.end]),
                K::OpenTagWithEcho => {
                    let close = echo_close(tokens, index + 1, text.len())?;
                    let rendered = static_echo_at(text, tokens, index, close)?;
                    index = close;
                    rendered
                }
                _ => return None,
            };
            if let Some(end) = part.bytes().position(&stop) {
                projected.push_str(&part[..end]);
                return Some((Cow::Owned(projected), part.as_bytes()[end]));
            }
            projected.push_str(&part);
            index += 1;
        }
        None
    }
}

fn static_echo_at<'a>(
    text: &'a str,
    tokens: &[Token],
    open: usize,
    close: usize,
) -> Option<Cow<'a, str>> {
    let body = &tokens[open + 1..close];
    if body.iter().any(|token| {
        !token.is_trivia()
            && !matches!(
                token.kind,
                K::LNumber
                    | K::ConstantEncapsedString
                    | K::Char(b'(' | b')' | b'+' | b'-' | b'*' | b'%' | b'.' | b';')
            )
    }) {
        return None;
    }
    let ProjectedEcho::Static(value) =
        projected_echo(text, tokens[open].start..tokens[close].end, body, |_| false)?
    else {
        return None;
    };
    Some(value)
}

/// Render known short echoes for language queries and mark unknown PHP output.
/// Only the final, written fragment can receive completion edits.
pub(super) fn embedded_prefix<'a>(
    text: &'a str,
    analysis: &'a FileAnalysis,
    range: Bytes<usize>,
) -> Option<EmbeddedPrefix<'a>> {
    let offset = range.end;
    let fragment = super::util::tokens_at(&analysis.tokens, range.end, true)
        .find(|token| token.kind == K::InlineHtml)?;
    let source = if fragment.start <= range.start {
        Cow::Borrowed(&text[range])
    } else {
        let tokens = &analysis.tokens;
        let mut index = tokens.partition_point(|token| token.end <= range.start);
        let mut cursor = range.start;
        let mut projected = String::new();
        while let Some(token) = tokens.get(index).filter(|token| token.start < offset) {
            if token.kind == K::InlineHtml {
                let start = token.start.max(range.start);
                if cursor < start {
                    projected.push('\0');
                }
                cursor = token.end.min(offset);
                projected.push_str(&text[start..cursor]);
            } else if token.kind == K::OpenTagWithEcho
                && token.start >= range.start
                && let Some(close) = echo_close(tokens, index + 1, offset)
            {
                let end = tokens[close].end;
                if let Some(value) = static_echo_at(text, tokens, index, close) {
                    if cursor < token.start {
                        projected.push('\0');
                    }
                    projected.push_str(&value);
                    cursor = end;
                }
                index = close;
            }
            index += 1;
        }
        if cursor < offset {
            projected.push('\0');
        }
        Cow::Owned(projected)
    };
    Some(EmbeddedPrefix {
        text: source,
        fragment,
        offset,
    })
}

fn project_html(text: &str, tokens: &[Token], range: Bytes<usize>) -> Vec<u8> {
    let mut projection = vec![0; range.len()];
    let first = tokens.partition_point(|token| token.end <= range.start);
    for token in tokens[first..]
        .iter()
        .take_while(|token| token.start < range.end)
    {
        if token.kind == K::InlineHtml {
            let start = token.start.max(range.start);
            let end = token.end.min(range.end);
            projection[start - range.start..end - range.start]
                .copy_from_slice(&text.as_bytes()[start..end]);
        }
    }
    projection
}

struct HtmlEcho {
    rendered: Bytes<usize>,
    source: Bytes<usize>,
    literal_start: Option<usize>,
}

/// Render only known echoes in the HTML used for selector lookup. Keep the
/// surrounding source coordinates for definition ranges. The editor's HTML
/// contexts and format ranges continue to use byte-preserving masks.
fn project_selector_html(text: &str, tokens: &[Token]) -> (Vec<u8>, Vec<HtmlEcho>) {
    let mut output = Vec::with_capacity(text.len());
    let mut echoes = Vec::new();
    let mut cursor = 0;
    let mut index = 0;
    while let Some(token) = tokens.get(index) {
        if token.kind == K::InlineHtml {
            output.resize(output.len() + token.start - cursor, 0);
            output.extend_from_slice(&text.as_bytes()[token.start..token.end]);
            cursor = token.end;
        } else if token.kind == K::OpenTagWithEcho
            && let Some(close) = echo_close(tokens, index + 1, text.len())
        {
            if let Some(rendered) = static_echo_at(text, tokens, index, close) {
                output.resize(output.len() + token.start - cursor, 0);
                let start = output.len();
                output.extend_from_slice(rendered.as_bytes());
                let literal_start = match rendered {
                    Cow::Borrowed(literal) => {
                        Some(literal.as_ptr() as usize - text.as_ptr() as usize)
                    }
                    Cow::Owned(_) => None,
                };
                cursor = tokens[close].end;
                echoes.push(HtmlEcho {
                    rendered: start..output.len(),
                    source: token.start..cursor,
                    literal_start,
                });
            }
            index = close;
        }
        index += 1;
    }
    output.resize(output.len() + text.len() - cursor, 0);
    (output, echoes)
}

fn selector_source_edge(echoes: &[HtmlEcho], byte: usize, after: bool) -> u32 {
    let i = echoes.partition_point(|echo| echo.rendered.end <= byte);
    if let Some(echo) = echoes.get(i).filter(|echo| echo.rendered.start <= byte) {
        if let Some(start) = echo.literal_start {
            return (start + byte - echo.rendered.start + usize::from(after)) as u32;
        }
        // An evaluated expression has no byte-for-byte source spelling.
        return (if after {
            echo.source.end
        } else {
            echo.source.start
        }) as u32;
    }
    let source = if i == 0 {
        byte
    } else {
        let previous = &echoes[i - 1];
        previous.source.end + byte - previous.rendered.end
    };
    (source + usize::from(after)) as u32
}

pub(super) fn html_selectors<'a>(
    text: &str,
    analysis: &'a FileAnalysis,
    marker: u8,
) -> Vec<&'a str> {
    let mut names: Vec<_> = html_selector_spans(text, analysis, marker)
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

pub(super) fn html_selector_spans<'a>(
    text: &str,
    analysis: &'a FileAnalysis,
    marker: u8,
) -> &'a [(String, Span)] {
    // CSS and DOM requests share this index until a new file analysis replaces it.
    let targets = analysis.template_selectors.get_or_init(|| {
        let mut targets = TemplateSelectors::default();
        scan_html(text, analysis, text.len(), None, Some(&mut targets), None);
        Arc::new(targets)
    });
    if marker == b'.' {
        &targets.classes
    } else {
        &targets.ids
    }
}

pub(super) enum EmbeddedRegion {
    TagGap(Bytes<usize>, &'static str),
    Style(Bytes<usize>),
    StyleAttribute(Bytes<usize>, Option<u8>),
    Script(Bytes<usize>),
}

pub(super) fn embedded_regions(text: &str, analysis: &FileAnalysis) -> Vec<EmbeddedRegion> {
    let mut regions = Vec::new();
    scan_html(text, analysis, text.len(), None, None, Some(&mut regions));
    regions
}

fn is_javascript_type(value: &str) -> bool {
    // HTML script types match the whole MIME essence string.
    [
        "module",
        "application/ecmascript",
        "application/javascript",
        "application/x-ecmascript",
        "application/x-javascript",
        "text/ecmascript",
        "text/javascript",
        "text/javascript1.0",
        "text/javascript1.1",
        "text/javascript1.2",
        "text/javascript1.3",
        "text/javascript1.4",
        "text/javascript1.5",
        "text/jscript",
        "text/livescript",
        "text/x-ecmascript",
        "text/x-javascript",
    ]
    .iter()
    .any(|kind| value.eq_ignore_ascii_case(kind))
}

/// Record horizontal gaps only, so existing tag wraps are retained.
fn tag_gap(
    source: &[u8],
    regions: &mut Vec<EmbeddedRegion>,
    range: Bytes<usize>,
    space: &'static str,
) {
    if !range.is_empty()
        && source[range.clone()] != *space.as_bytes()
        && source[range.clone()]
            .iter()
            .all(|byte| matches!(byte, b' ' | b'\t'))
    {
        regions.push(EmbeddedRegion::TagGap(range, space));
    }
}

struct RawTag<'a> {
    name: &'a [u8],
    tag_start: usize,
    body_start: usize,
    format_body: bool,
}

fn scan_html(
    text: &str,
    analysis: &FileAnalysis,
    end: usize,
    mut prefix: Option<&mut Option<HtmlCompletion>>,
    mut selectors: Option<&mut TemplateSelectors>,
    mut embedded: Option<&mut Vec<EmbeddedRegion>>,
) -> Vec<(Span, String)> {
    if !analysis
        .tokens
        .iter()
        .any(|token| token.kind == K::InlineHtml)
    {
        return Vec::new();
    }
    let (projection, echoes) = if selectors.is_some() {
        project_selector_html(text, &analysis.tokens)
    } else {
        (project_html(text, &analysis.tokens, 0..end), Vec::new())
    };
    let end = projection.len();
    let mut cursor = 0;
    let mut raw_tag: Option<RawTag<'_>> = None;
    let mut paths = Vec::new();
    let mut open_tags: Vec<&[u8]> = Vec::new();
    while let Some(relative) = projection[cursor..].iter().position(|byte| *byte == b'<') {
        let start = cursor + relative;
        cursor = start + 1;
        let closing = projection.get(cursor) == Some(&b'/');
        if let Some(current_raw) = &raw_tag {
            let raw = current_raw.name;
            if !closing {
                continue;
            }
            let tail = &projection[cursor + 1..];
            let raw_end = tail
                .get(..raw.len())
                .is_some_and(|name| name.eq_ignore_ascii_case(raw))
                && tail
                    .get(raw.len())
                    .is_some_and(|byte| matches!(*byte, b'>' | b'/') || byte.is_ascii_whitespace());
            // A partial raw closing tag can itself be completed at the cursor.
            if !raw_end
                && !(prefix.is_some()
                    && tail.len() <= raw.len()
                    && raw[..tail.len()].eq_ignore_ascii_case(tail))
            {
                continue;
            }
            // Legacy script escapes can hide an apparent closing tag from
            // the browser. Stop collecting edits once the boundary is ambiguous.
            if embedded.is_some()
                && raw.eq_ignore_ascii_case(b"script")
                && projection[current_raw.body_start..start]
                    .windows(4)
                    .any(|part| part == b"<!--")
            {
                break;
            }
            if raw_end
                && current_raw.format_body
                && let Some(regions) = &mut embedded
                && !projection[current_raw.tag_start..current_raw.body_start].contains(&0)
                && matches!(
                    tail[raw.len()..].trim_ascii_start(),
                    [b'>', ..] | [b'/', b'>', ..]
                )
            {
                let body = current_raw.body_start..start;
                if raw.eq_ignore_ascii_case(b"style") {
                    regions.push(EmbeddedRegion::Style(body));
                } else if raw.eq_ignore_ascii_case(b"script") {
                    regions.push(EmbeddedRegion::Script(body));
                }
            }
            raw_tag = None;
        }
        if closing {
            cursor += 1;
        }
        if projection[start..].starts_with(b"<!--") {
            let Some(end) = projection[cursor + 3..]
                .windows(3)
                .position(|part| part == b"-->")
            else {
                break;
            };
            cursor += 3 + end + 3;
            continue;
        }
        if projection[start..].starts_with(b"<![CDATA[") {
            let Some(close) = projection[start + 9..]
                .windows(3)
                .position(|part| part == b"]]>")
            else {
                break;
            };
            cursor = start + 9 + close + 3;
            continue;
        }
        let name_start = cursor;
        if projection
            .get(name_start)
            .is_some_and(|byte| !byte.is_ascii_alphabetic())
        {
            continue;
        }
        // HTML tag names extend to a delimiter. A name like script_widget
        // must not enter the script data state. NUL marks projected PHP.
        while projection
            .get(cursor)
            .is_some_and(|byte| !matches!(*byte, 0 | b'/' | b'>') && !byte.is_ascii_whitespace())
        {
            cursor += 1;
        }
        if cursor == end
            && let Some(prefix) = prefix.as_deref_mut()
            && projection
                .get(name_start)
                .is_none_or(u8::is_ascii_alphabetic)
        {
            *prefix = Some(if closing {
                let mut names = Vec::new();
                for tag in open_tags.iter().rev() {
                    if let Ok(tag) = std::str::from_utf8(tag) {
                        let tag = tag.to_ascii_lowercase();
                        if !names.contains(&tag) {
                            names.push(tag);
                        }
                    }
                }
                HtmlCompletion::CloseTag {
                    start: name_start,
                    names,
                }
            } else {
                HtmlCompletion::Tag(name_start)
            });
        }
        let tag = &projection[name_start..cursor];
        if !tag.first().is_some_and(u8::is_ascii_alphabetic) {
            continue;
        }
        if closing {
            while projection.get(cursor).is_some_and(u8::is_ascii_whitespace) {
                cursor += 1;
            }
            if projection.get(cursor) == Some(&b'>') {
                cursor += 1;
                if let Some(index) = open_tags
                    .iter()
                    .rposition(|open| open.eq_ignore_ascii_case(tag))
                {
                    open_tags.truncate(index);
                }
            }
            continue;
        }
        let mut tag_paths = Vec::new();
        let mut tag_selectors = TemplateSelectors::default();
        let mut javascript = true;
        let mut raw_type_seen = false;
        let mut id_seen = false;
        let mut class_seen = false;
        let mut tag_regions = Vec::new();
        let mut previous_end = cursor;
        let mut seen = Vec::new();
        let mut attribute_start = None;
        while cursor < projection.len() {
            let byte = projection[cursor];
            attribute_start = None;
            if byte == b'>' {
                if let Some(regions) = &mut embedded {
                    let tag_bytes = &projection[start..cursor];
                    if let Some(first) = tag_bytes.iter().position(|byte| *byte == 0) {
                        let last = tag_bytes.iter().rposition(|byte| *byte == 0).unwrap();
                        // A projected style value requires a written tag boundary.
                        regions.extend(tag_regions.into_iter().filter(|region| {
                            matches!(region, EmbeddedRegion::StyleAttribute(value, Some(_))
                                if value.start <= start + first && start + last < value.end)
                        }));
                    } else {
                        tag_gap(&projection, &mut tag_regions, previous_end..cursor, "");
                        regions.append(&mut tag_regions);
                    }
                }
                cursor += 1;
                if prefix.is_some() {
                    close_optional_tags(&mut open_tags, tag);
                    if !is_void_element(tag) {
                        open_tags.push(tag);
                    }
                }
                paths.append(&mut tag_paths);
                if let Some(targets) = &mut selectors {
                    targets.ids.append(&mut tag_selectors.ids);
                    targets.classes.append(&mut tag_selectors.classes);
                }
                if tag.eq_ignore_ascii_case(b"plaintext") {
                    return paths;
                }
                if [
                    b"script".as_slice(),
                    b"style",
                    b"textarea",
                    b"title",
                    b"xmp",
                    b"iframe",
                    b"noembed",
                    b"noframes",
                    b"noscript",
                ]
                .iter()
                .any(|name| tag.eq_ignore_ascii_case(name))
                {
                    raw_tag = Some(RawTag {
                        name: tag,
                        tag_start: start,
                        body_start: cursor,
                        format_body: javascript,
                    });
                }
                break;
            }
            if byte == b'<' {
                break;
            }
            if byte.is_ascii_whitespace() || byte == 0 || matches!(byte, b'/' | b'=') {
                cursor += 1;
                if byte.is_ascii_whitespace() && cursor == end {
                    attribute_start = Some(cursor);
                }
                continue;
            }
            let key_start = cursor;
            while projection.get(cursor).is_some_and(|byte| {
                !byte.is_ascii_whitespace() && !matches!(byte, 0 | b'=' | b'>' | b'<')
            }) {
                cursor += 1;
            }
            let key = &projection[key_start..cursor];
            let key_end = cursor;
            if embedded.is_some() {
                tag_gap(&projection, &mut tag_regions, previous_end..key_start, " ");
            }
            previous_end = key_end;
            if cursor == end {
                attribute_start = Some(key_start);
            } else if prefix.is_some()
                && let Ok(key) = std::str::from_utf8(key)
            {
                seen.push(key.to_ascii_lowercase());
            }
            while projection.get(cursor).is_some_and(u8::is_ascii_whitespace) {
                cursor += 1;
            }
            if cursor == end && attribute_start.is_none() {
                attribute_start = Some(cursor);
            }
            let script = tag.eq_ignore_ascii_case(b"script");
            let style = tag.eq_ignore_ascii_case(b"style");
            let raw_type = (script || style) && key.eq_ignore_ascii_case(b"type") && !raw_type_seen;
            raw_type_seen |= raw_type;
            let selector = if selectors.is_none() {
                None
            } else if key.eq_ignore_ascii_case(b"class")
                && !std::mem::replace(&mut class_seen, true)
            {
                Some((&mut tag_selectors.classes, true))
            } else if key.eq_ignore_ascii_case(b"id") && !std::mem::replace(&mut id_seen, true) {
                Some((&mut tag_selectors.ids, false))
            } else {
                None
            };
            if projection.get(cursor) != Some(&b'=') {
                continue;
            }
            let equals = cursor;
            cursor += 1;
            while projection.get(cursor).is_some_and(u8::is_ascii_whitespace) {
                cursor += 1;
            }
            if embedded.is_some() {
                tag_gap(&projection, &mut tag_regions, key_end..equals, "");
                tag_gap(&projection, &mut tag_regions, equals + 1..cursor, "");
            }
            let quote = projection
                .get(cursor)
                .copied()
                .filter(|byte| matches!(byte, b'\'' | b'"'));
            cursor += usize::from(quote.is_some());
            let value_start = cursor;
            while let Some(byte) = projection.get(cursor) {
                if quote.map_or(byte.is_ascii_whitespace() || *byte == b'>', |quote| {
                    *byte == quote
                }) {
                    break;
                }
                cursor += 1;
            }
            let value_end = cursor;
            if raw_type {
                let value = std::str::from_utf8(&projection[value_start..value_end])
                    .unwrap_or_default()
                    .trim_ascii();
                javascript = !projection[value_start..value_end].contains(&0)
                    && (value.is_empty()
                        || style && value.eq_ignore_ascii_case("text/css")
                        || script && is_javascript_type(value));
            }

            if cursor == end
                && (key.eq_ignore_ascii_case(b"style")
                    || !projection[value_start..value_end].contains(&0))
                && let Some(prefix) = prefix.as_deref_mut()
                && let (Ok(tag), Ok(attribute)) =
                    (std::str::from_utf8(tag), std::str::from_utf8(key))
            {
                *prefix = Some(HtmlCompletion::Value {
                    start: value_start,
                    tag: tag.to_ascii_lowercase(),
                    attribute: attribute.to_ascii_lowercase(),
                    quote,
                });
            }
            if embedded.is_some()
                && key.eq_ignore_ascii_case(b"style")
                && quote.is_none_or(|quote| projection.get(value_end) == Some(&quote))
                && (quote.is_some() || !projection[value_start..value_end].contains(&0))
            {
                tag_regions.push(EmbeddedRegion::StyleAttribute(
                    value_start..value_end,
                    quote,
                ));
            }
            cursor += usize::from(quote.is_some() && cursor < projection.len());
            previous_end = cursor;
            if let Some((targets, is_class)) = selector
                && let Ok(value) = std::str::from_utf8(&projection[value_start..value_end])
            {
                for name in value.split_ascii_whitespace() {
                    if name
                        .as_bytes()
                        .first()
                        .is_some_and(|byte| byte.is_ascii_alphabetic() || *byte == b'_')
                        && name
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                        && (is_class || name == value)
                    {
                        let start = value_start + name.as_ptr() as usize - value.as_ptr() as usize;
                        targets.push((
                            name.to_owned(),
                            Span {
                                start: selector_source_edge(&echoes, start, false),
                                end: selector_source_edge(&echoes, start + name.len() - 1, true),
                            },
                        ));
                    }
                }
            }
            if selectors.is_none()
                && (key.eq_ignore_ascii_case(b"href") || key.eq_ignore_ascii_case(b"src"))
                && value_start < value_end
                && !projection[value_start..value_end].contains(&0)
                && let Some(value) = text.get(value_start..value_end)
            {
                tag_paths.push((
                    Span {
                        start: value_start as u32,
                        end: value_end as u32,
                    },
                    value.to_owned(),
                ));
            }
        }
        if cursor == end
            && let Some(start) = attribute_start
            && let Some(prefix) = prefix.as_deref_mut()
            && let Ok(tag) = std::str::from_utf8(tag)
        {
            *prefix = Some(HtmlCompletion::Attribute {
                start,
                tag: tag.to_ascii_lowercase(),
                seen,
            });
        }
    }
    if let Some(raw_tag) = raw_tag
        && let Some(prefix) = prefix
    {
        if raw_tag.format_body && raw_tag.name.eq_ignore_ascii_case(b"style") {
            *prefix = Some(HtmlCompletion::Style(raw_tag.body_start));
        } else if raw_tag.format_body && raw_tag.name.eq_ignore_ascii_case(b"script") {
            *prefix = Some(HtmlCompletion::Script(raw_tag.body_start));
        }
    }
    paths
}

/// Track common omitted end tags within the current container.
fn close_optional_tags(open: &mut Vec<&[u8]>, incoming: &[u8]) {
    let incoming = incoming.to_ascii_lowercase();
    let (targets, boundaries): (&[&[u8]], &[&[u8]]) = match incoming.as_slice() {
        b"li" => (&[b"li"], &[b"ul", b"ol", b"menu"]),
        b"dt" | b"dd" => (&[b"dt", b"dd"], &[b"dl"]),
        b"rt" | b"rp" => (&[b"rt", b"rp"], &[b"ruby"]),
        b"option" => (&[b"option"], &[b"select", b"datalist", b"optgroup"]),
        b"optgroup" => (&[b"optgroup", b"option"], &[b"select", b"datalist"]),
        b"td" | b"th" => (&[b"td", b"th"], &[b"tr", b"table"]),
        b"tr" => (&[b"tr"], &[b"tbody", b"thead", b"tfoot", b"table"]),
        b"thead" | b"tbody" | b"tfoot" => (&[b"thead", b"tbody", b"tfoot"], &[b"table"]),
        _ => (&[], &[]),
    };
    let mut close = None;
    for (index, tag) in open.iter().enumerate().rev() {
        if boundaries.iter().any(|name| tag.eq_ignore_ascii_case(name)) {
            break;
        }
        if targets.iter().any(|name| tag.eq_ignore_ascii_case(name)) {
            close = Some(index);
            if incoming != b"optgroup" {
                break;
            }
        }
    }
    if let Some(index) = close {
        open.truncate(index);
    }
    if matches!(
        incoming.as_slice(),
        b"address"
            | b"article"
            | b"aside"
            | b"blockquote"
            | b"div"
            | b"dl"
            | b"fieldset"
            | b"footer"
            | b"form"
            | b"h1"
            | b"h2"
            | b"h3"
            | b"h4"
            | b"h5"
            | b"h6"
            | b"header"
            | b"hr"
            | b"main"
            | b"menu"
            | b"nav"
            | b"ol"
            | b"p"
            | b"pre"
            | b"section"
            | b"table"
            | b"ul"
    ) {
        for (index, tag) in open.iter().enumerate().rev() {
            if [b"button".as_slice(), b"table", b"td", b"th", b"template"]
                .iter()
                .any(|boundary| tag.eq_ignore_ascii_case(boundary))
            {
                break;
            }
            if tag.eq_ignore_ascii_case(b"p") {
                open.truncate(index);
                break;
            }
        }
    }
}

fn is_void_element(tag: &[u8]) -> bool {
    [
        "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param",
        "source", "track", "wbr",
    ]
    .iter()
    .any(|name| tag.eq_ignore_ascii_case(name.as_bytes()))
}

fn include_paths(
    text: &str,
    analysis: &FileAnalysis,
    path: &Path,
    root: Option<&Path>,
) -> Vec<(Span, String)> {
    let tokens: Vec<_> = analysis
        .tokens
        .iter()
        .filter(|token| !token.is_trivia())
        .collect();
    tokens
        .iter()
        .enumerate()
        .filter_map(|(index, token)| {
            if !matches!(
                token.kind,
                K::Include | K::IncludeOnce | K::Require | K::RequireOnce
            ) {
                return None;
            }
            let mut rest = &tokens[index + 1..];
            let (span, value) = path_expression(text, &mut rest, path, root, 0)?;
            // Reject an otherwise static prefix of a dynamic expression.
            if rest.first().is_some_and(|token| {
                !matches!(
                    token.kind,
                    K::Char(b';' | b')' | b',' | b']' | b'}') | K::CloseTag
                )
            }) {
                return None;
            }
            Some((span, value))
        })
        .collect()
}

fn path_expression(
    text: &str,
    rest: &mut &[&Token],
    path: &Path,
    root: Option<&Path>,
    depth: usize,
) -> Option<(Span, String)> {
    if depth == 32 {
        return None;
    }
    let (mut span, mut value) = path_atom(text, rest, path, root, depth)?;
    while rest
        .first()
        .is_some_and(|token| token.kind == K::Char(b'.'))
    {
        *rest = &rest[1..];
        let (next, suffix) = path_atom(text, rest, path, root, depth)?;
        span.end = next.end;
        value.push_str(&suffix);
    }
    Some((span, value))
}

fn path_atom(
    text: &str,
    rest: &mut &[&Token],
    path: &Path,
    root: Option<&Path>,
    depth: usize,
) -> Option<(Span, String)> {
    let (token, tail) = rest.split_first()?;
    *rest = tail;
    let mut span = Span {
        start: token.start as u32,
        end: token.end as u32,
    };
    let value = match token.kind {
        K::ConstantEncapsedString => {
            let decoded = decode(text.get(token.start..token.end)?)?;
            span.start += decoded.content_start as u32;
            span.end = (token.start + decoded.content_end) as u32;
            decoded.value
        }
        K::Dir => path.parent()?.to_str()?.to_owned(),
        K::File => path.to_str()?.to_owned(),
        K::Variable if token.text(text.as_bytes()) == b"$_SERVER" => {
            let [open, key, close, tail @ ..] = *rest else {
                return None;
            };
            if open.kind != K::Char(b'[')
                || close.kind != K::Char(b']')
                || key.kind != K::ConstantEncapsedString
                || decode(text.get(key.start..key.end)?)?.value != "DOCUMENT_ROOT"
            {
                return None;
            }
            *rest = tail;
            span.end = close.end as u32;
            root?.to_str()?.to_owned()
        }
        K::Char(b'(') => {
            let result = path_expression(text, rest, path, root, depth + 1)?;
            let (close, tail) = rest.split_first()?;
            if close.kind != K::Char(b')') {
                return None;
            }
            *rest = tail;
            return Some(result);
        }
        _ => return None,
    };
    Some((span, value))
}

fn see_paths(text: &str, analysis: &FileAnalysis) -> Vec<(Span, String)> {
    let mut paths = Vec::new();
    for token in analysis
        .tokens
        .iter()
        .filter(|token| token.kind == K::DocComment)
    {
        let mut offset = token.start;
        for line in text[token.start..token.end].split_inclusive('\n') {
            let body = line
                .trim_start()
                .trim_start_matches("/**")
                .trim_start_matches('*')
                .trim_start();
            if let Some(after) = body
                .strip_prefix("@see")
                .filter(|rest| rest.starts_with(char::is_whitespace))
            {
                let after = after.trim_start();
                let value = if let Some(quoted) = after.strip_prefix('"') {
                    quoted.split_once('"').map_or("", |(value, _)| value)
                } else if let Some(quoted) = after.strip_prefix('\'') {
                    quoted.split_once('\'').map_or("", |(value, _)| value)
                } else {
                    after.split_whitespace().next().unwrap_or("")
                };
                if !value.is_empty()
                    && (value.contains('/') || Path::new(value).extension().is_some())
                {
                    let start = offset + line.len() - after.len()
                        + usize::from(after.starts_with(['"', '\'']));
                    paths.push((
                        Span {
                            start: start as u32,
                            end: (start + value.len()) as u32,
                        },
                        value.to_owned(),
                    ));
                }
            }
            offset += line.len();
        }
    }
    paths
}

struct Literal {
    value: String,
    /// content bounds relative to the token text, quotes excluded
    content_start: usize,
    content_end: usize,
}

fn decode(raw: &str) -> Option<Literal> {
    let bytes = raw.as_bytes();
    let quote_offset = if bytes.len() >= 2
        && matches!(bytes[0], b'b' | b'B')
        && matches!(bytes[1], b'\'' | b'"')
    {
        1
    } else {
        0
    };
    let quote = *bytes.get(quote_offset)?;
    if quote != b'\'' && quote != b'"' {
        return None;
    }
    let content_start = quote_offset + 1;
    let content_end = bytes.len().checked_sub(1)?;
    if content_end < content_start || bytes[content_end] != quote {
        return None;
    }
    let inner = &bytes[content_start..content_end];
    let value = if quote == b'"' {
        lit::unescape_double(inner, b'"')
    } else {
        lit::unescape_single(inner)
    };
    Some(Literal {
        value: String::from_utf8(value).ok()?,
        content_start,
        content_end,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;

    #[test]
    fn html_assets_skip_dynamic_and_raw_text_content() {
        let source = r#"<link HREF='styles.css?v=1'>
<!-- <img src="comment.png"> -->
<script>const html = '<img src="fake.png">';</script>
<img src="<?= $asset ?>.png">
<img alt="<?= $title ?>" src=real.png>
<a href="/guide.html#section">Guide</a>"#;
        let analysis = analyze(source.as_bytes(), true);
        let paths = html_paths(source, &analysis);
        assert_eq!(
            paths
                .iter()
                .map(|(_, path)| path.as_str())
                .collect::<Vec<_>>(),
            ["styles.css?v=1", "real.png", "/guide.html#section"]
        );
        for (span, path) in paths {
            assert_eq!(&source[span.start as usize..span.end as usize], path);
        }
    }

    #[test]
    fn extracts_literal_include_targets() {
        let source = r#"<?php
include 'a.php';
require_once "dir/b.php";
include $dynamic;
require sprintf('%s.php', $name);
include 'https://example.com/x.php';
include_once 'skip$interpolation.php';
require __DIR__ . '/dir/c.php';
require __DIR__ . $suffix;
"#;
        let analysis = analyze(source.as_bytes(), true);
        let literals = include_paths(source, &analysis, Path::new("/project/file.php"), None);
        let values: Vec<&str> = literals.iter().map(|(_, value)| value.as_str()).collect();
        assert_eq!(
            values,
            [
                "a.php",
                "dir/b.php",
                "https://example.com/x.php",
                "skip$interpolation.php",
                "/project/dir/c.php"
            ]
        );
        let (span, _) = &literals[0];
        assert_eq!(&source[span.start as usize..span.end as usize], "a.php");
        assert_eq!(
            &source[literals[1].0.start as usize..literals[1].0.end as usize],
            "dir/b.php"
        );
    }

    #[test]
    fn decodes_quotes_and_binary_prefix() {
        assert_eq!(decode(r#"'a\'b.php'"#).unwrap().value, "a'b.php");
        assert_eq!(decode(r#""a\\b.php""#).unwrap().value, "a\\b.php");
        assert_eq!(decode(r#"B"a.php""#).unwrap().value, "a.php");
        assert_eq!(decode(r#"b'a.php'"#).unwrap().value, "a.php");
        assert!(decode("not-a-string").is_none());
    }

    #[test]
    fn resolves_static_expressions_and_local_doc_paths() {
        let source = r#"<?php
require (__DIR__ . '/lib/' . 'a.php');
require $_SERVER['DOCUMENT_ROOT'] . '/index.php';
include 'wrong.php' . $suffix;
include ('wrong.php') . $suffix;
/** @see "docs/API Guide.md" more details */
/**
 * @see ./notes.md
 * @see Namespace\Type::method()
 */
"#;
        let analysis = analyze(source.as_bytes(), true);
        let paths = include_paths(
            source,
            &analysis,
            Path::new("/app/src/x.php"),
            Some(Path::new("/app/public")),
        );
        assert_eq!(
            paths.into_iter().map(|(_, path)| path).collect::<Vec<_>>(),
            ["/app/src/lib/a.php", "/app/public/index.php"]
        );
        let paths = see_paths(source, &analysis);
        assert_eq!(paths.len(), 2);
        for (span, path) in paths {
            assert_eq!(&source[span.start as usize..span.end as usize], path);
        }
    }

    #[test]
    fn content_span_excludes_quotes() {
        let source = "<?php include 'a.php';";
        let analysis = analyze(source.as_bytes(), true);
        let literals = include_paths(source, &analysis, Path::new("/project/file.php"), None);
        let (span, _) = &literals[0];
        assert_eq!(&source[span.start as usize..span.end as usize], "a.php");
        assert_eq!(source.as_bytes()[span.start as usize - 1], b'\'');
    }
}

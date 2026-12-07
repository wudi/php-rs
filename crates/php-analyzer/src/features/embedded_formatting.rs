//! Formatting for static ranges in PHP templates.

use std::{borrow::Cow, ops, path::Path, time::Duration};

use dprint_plugin_typescript::{
    FormatTextOptions,
    configuration::{ConfigurationBuilder, SortOrder},
};
use lsp_types::{FormattingOptions, Range, TextEdit};
use malva::config::{FormatOptions as CssOptions, LineBreak};
use php_lexer::TokenKind as K;
use similar::{DiffTag, TextDiff, utils::TextDiffRemapper};

use crate::{analysis::FileAnalysis, document::Document};

use super::embedded_echo::{ProjectedEcho, echo_close, projected_echo};
use super::links::{EmbeddedRegion, embedded_regions};

mod json;

pub(super) fn format(
    document: &Document,
    analysis: &FileAnalysis,
    options: &FormattingOptions,
    range: Option<Range>,
) -> Vec<TextEdit> {
    // Block formatting can move PHP source lines. Also leave the compiler
    // halt offset and its payload alone.
    if analysis
        .tokens
        .iter()
        .any(|token| matches!(token.kind, K::Line | K::HaltCompiler))
    {
        return Vec::new();
    }
    let text = &document.text;
    let regions = embedded_regions(text, analysis);
    if regions.is_empty() {
        return Vec::new();
    }
    let (start, end) = range.map_or((0, text.len()), |range| {
        (document.offset(range.start), document.offset(range.end))
    });
    let crlf = text.contains("\r\n");
    let newline = if crlf { "\r\n" } else { "\n" };
    let width = options.tab_size.clamp(1, 16) as u8;
    let mut css = CssOptions::default();
    css.layout.indent_width = usize::from(width);
    css.layout.use_tabs = !options.insert_spaces;
    css.layout.line_break = if crlf { LineBreak::Crlf } else { LineBreak::Lf };
    let js = ConfigurationBuilder::new()
        .indent_width(width)
        .use_tabs(!options.insert_spaces)
        .new_line_kind(
            (if crlf { "crlf" } else { "lf" })
                .parse()
                .expect("dprint newline kind"),
        )
        .module_sort_import_declarations(SortOrder::Maintain)
        .module_sort_export_declarations(SortOrder::Maintain)
        .build();

    regions
        .into_iter()
        .filter_map(|region| {
            let span = match &region {
                EmbeddedRegion::TagGap(span, _)
                | EmbeddedRegion::Style(span)
                | EmbeddedRegion::StyleAttribute(span, _)
                | EmbeddedRegion::Script(span) => span,
            };
            let mut edit = span.clone();
            if span.start < start || span.end > end {
                if matches!(
                    region,
                    EmbeddedRegion::TagGap(..) | EmbeddedRegion::StyleAttribute(_, None)
                ) {
                    return None;
                }
                edit.start = edit.start.max(start);
                edit.end = edit.end.min(end);
                if edit.is_empty() {
                    return None;
                }
            }
            let source = text.get(span.clone())?;
            if ["{{", "{%", "{#", "{!!"]
                .iter()
                .any(|marker| source.contains(marker))
            {
                return None;
            }
            let edits = match &region {
                EmbeddedRegion::TagGap(_, spacing) => {
                    if *spacing == &text[edit.clone()] {
                        return None;
                    }
                    vec![(edit, (*spacing).to_owned())]
                }
                EmbeddedRegion::StyleAttribute(_, quote) => {
                    let body = BlockSource::new(text, analysis, span.clone(), edit, false)?;
                    format_projected(body, |source| format_style_attribute(source, *quote, &css))?
                }
                EmbeddedRegion::Style(_) | EmbeddedRegion::Script(_) => {
                    let script = matches!(region, EmbeddedRegion::Script(_));
                    let body = BlockSource::new(text, analysis, span.clone(), edit, script)?;
                    format_block(body, newline, script, |source| {
                        if !script {
                            return malva::format_text(source, malva::Syntax::Css, &css).ok();
                        }
                        let formatted = dprint_plugin_typescript::format_text(FormatTextOptions {
                            path: Path::new("embedded.js"),
                            extension: None,
                            text: source.into(),
                            config: &js,
                            external_formatter: None,
                            arena_pool: None,
                        })
                        .ok()?;
                        Some(formatted.unwrap_or_else(|| source.to_owned()))
                    })?
                }
            };
            Some(
                edits
                    .into_iter()
                    .map(|(span, text)| text_edit(document, span, text)),
            )
        })
        .flatten()
        .collect()
}

fn text_edit(document: &Document, span: ops::Range<usize>, new_text: String) -> TextEdit {
    TextEdit {
        range: Range::new(document.position(span.start), document.position(span.end)),
        new_text,
    }
}

struct Fragment {
    projected: ops::Range<usize>,
    original: ops::Range<usize>,
    newline_sensitive_suffix: Option<u8>,
}

struct BlockSource<'a> {
    rendered: Cow<'a, str>,
    fragments: Vec<Fragment>,
    json_markers: Vec<String>,
    whole_static_block: bool,
}

impl<'a> BlockSource<'a> {
    fn new(
        text: &'a str,
        analysis: &FileAnalysis,
        body: ops::Range<usize>,
        selection: ops::Range<usize>,
        script: bool,
    ) -> Option<Self> {
        let source = &text[body.clone()];
        if !source.contains("<?") {
            return Some(Self {
                rendered: Cow::Borrowed(source),
                fragments: vec![Fragment {
                    projected: selection.start - body.start..selection.end - body.start,
                    original: selection.clone(),
                    newline_sensitive_suffix: None,
                }],
                json_markers: Vec::new(),
                whole_static_block: selection == body,
            });
        }
        let mut rendered = String::new();
        let mut fragments = Vec::new();
        let mut json_markers = Vec::new();
        let tokens = &analysis.tokens;
        let mut cursor = body.start;
        let mut close_can_consume_newline = false;
        let mut index = tokens.partition_point(|token| token.end <= body.start);
        while cursor < body.end {
            let token = tokens.get(index)?;
            match token.kind {
                K::InlineHtml if token.start <= cursor => {
                    let end = token.end.min(body.end);
                    let start_selected = cursor.max(selection.start);
                    let end_selected = end.min(selection.end);
                    if start_selected < end_selected {
                        fragments.push(Fragment {
                            projected: rendered.len() + start_selected - cursor
                                ..rendered.len() + end_selected - cursor,
                            original: start_selected..end_selected,
                            // PHP swallows the first newline after a closing tag.
                            // Do not create one where the original tag had none.
                            newline_sensitive_suffix: (close_can_consume_newline
                                && start_selected == cursor)
                                .then(|| {
                                    text.as_bytes()
                                        .get(end_selected)
                                        .copied()
                                        .unwrap_or_default()
                                }),
                        });
                    }
                    rendered.push_str(&text[cursor..end]);
                    cursor = end;
                    close_can_consume_newline = false;
                }
                K::OpenTagWithEcho if token.start == cursor => {
                    let after_open = index + 1;
                    index = echo_close(tokens, after_open, body.end)?;
                    let close = &tokens[index];
                    let output = projected_echo(
                        text,
                        token.start..close.end,
                        &tokens[after_open..index],
                        |expression| {
                            script && json::is_json_value(expression, analysis, token.start as u32)
                        },
                    )?;
                    match output {
                        ProjectedEcho::Static(text) if !text.is_empty() => rendered.push_str(&text),
                        ProjectedEcho::Static(_) => return None,
                        ProjectedEcho::Json => {
                            let marker = format!("{}{}__", json::MARKER_PREFIX, json_markers.len());
                            rendered.push_str(&marker);
                            json_markers.push(marker);
                        }
                    }
                    close_can_consume_newline =
                        close.end - close.start == 2 || text.as_bytes()[close.end - 1] == b'\r';
                    cursor = close.end;
                }
                _ => return None,
            }
            index += 1;
        }
        Some(Self {
            rendered: Cow::Owned(rendered),
            fragments,
            json_markers,
            whole_static_block: false,
        })
    }
}

fn format_block(
    body: BlockSource<'_>,
    newline: &str,
    script: bool,
    format: impl Fn(&str) -> Option<String>,
) -> Option<Vec<(ops::Range<usize>, String)>> {
    let closing = if script { "</script" } else { "</style" };
    let safe = |text: &str| {
        !text.contains("<?")
            && !text.to_ascii_lowercase().contains(closing)
            && !(script && text.contains("<!--"))
    };
    format_projected(body, |source| {
        if !safe(source) {
            return None;
        }
        let formatted = format(source)?;
        let content = formatted.trim_matches(['\r', '\n']);
        (!content.is_empty() && safe(content)).then(|| format!("{newline}{content}{newline}"))
    })
}

fn format_projected(
    body: BlockSource<'_>,
    canonical: impl Fn(&str) -> Option<String>,
) -> Option<Vec<(ops::Range<usize>, String)>> {
    let source = body.rendered.as_ref();
    // A projected request needs a diff and a second formatter pass.
    const PROJECTION_LIMIT: usize = 256 * 1024;
    if !body.whole_static_block && source.len() > PROJECTION_LIMIT
        || !json::valid_positions(source, &body.json_markers)
    {
        return None;
    }
    let formatted = canonical(source)?;
    if formatted == source {
        return None;
    }
    if body.whole_static_block {
        return Some(vec![(
            body.fragments.into_iter().next()?.original,
            formatted,
        )]);
    }
    if formatted.len() > PROJECTION_LIMIT || !json::valid_positions(&formatted, &body.json_markers)
    {
        return None;
    }
    let projected = project_changes(source, &formatted, &body.fragments)?;
    let mut candidate = source.to_owned();
    for (fragment, replacement) in projected.iter().rev() {
        candidate.replace_range(fragment.projected.clone(), replacement);
    }
    // The projected edits must preserve the formatter result, including
    // tokenization and JavaScript automatic semicolon insertion.
    if !json::valid_positions(&candidate, &body.json_markers)
        || canonical(&candidate).as_deref() != Some(formatted.as_str())
    {
        return None;
    }
    Some(
        projected
            .into_iter()
            .map(|(fragment, text)| (fragment.original.clone(), text))
            .collect(),
    )
}

fn project_changes<'a>(
    source: &str,
    formatted: &str,
    fragments: &'a [Fragment],
) -> Option<Vec<(&'a Fragment, String)>> {
    // Graphemes keep CRLF and multi-codepoint characters together in a diff.
    // Small inputs bound the work without letting scheduling change the edits.
    const SMALL_DIFF_BYTES: usize = 2048;
    let mut options = TextDiff::configure();
    if source.len() + formatted.len() > SMALL_DIFF_BYTES {
        options.timeout(Duration::from_millis(25));
    }
    let diff = options.diff_graphemes(source, formatted);
    let slices = TextDiffRemapper::from_text_diff(&diff, source, formatted);
    let mut cursor = 0;
    let mut hunks = Vec::new();
    for op in diff.ops() {
        let (tag, old, new) = op.as_tag_tuple();
        let start = cursor;
        if !old.is_empty() {
            cursor += slices.slice_old(old)?.len();
        }
        if tag != DiffTag::Equal {
            let replacement = if new.is_empty() {
                ""
            } else {
                slices.slice_new(new)?
            };
            hunks.push((start..cursor, replacement));
        }
    }
    let mut hunks = hunks.into_iter().peekable();
    let mut changes = Vec::new();
    for fragment in fragments {
        let range = &fragment.projected;
        let mut previous = range.start;
        let mut excerpt = String::new();
        while let Some((span, replacement)) = hunks.next_if(|(span, _)| span.start <= range.end) {
            if span.start < range.start || span.end > range.end {
                continue;
            }
            // A range ending at the start of a line excludes its indentation.
            if span.start == range.end && source[..span.start].ends_with('\n') {
                continue;
            }
            excerpt.push_str(&source[previous..span.start]);
            excerpt.push_str(replacement);
            previous = span.end;
        }
        excerpt.push_str(&source[previous..range.end]);
        if excerpt != source[range.clone()]
            && fragment.newline_sensitive_suffix.is_none_or(|suffix| {
                !matches!(
                    excerpt.as_bytes().first().copied().unwrap_or(suffix),
                    b'\n' | b'\r'
                )
            })
        {
            changes.push((fragment, excerpt));
        }
    }
    (!changes.is_empty()).then_some(changes)
}

fn format_style_attribute(source: &str, quote: Option<u8>, options: &CssOptions) -> Option<String> {
    // HTML character references would need decoding and re-encoding. Restrict
    // this synthetic rule to a single, directly representable declaration list.
    if source.contains(['&', '{', '}']) || source.contains("<?") || source.trim().is_empty() {
        return None;
    }
    let formatted =
        malva::format_text(&format!("x{{{source}}}"), malva::Syntax::Css, options).ok()?;
    let body = formatted
        .trim_end()
        .strip_prefix("x {")?
        .strip_suffix('}')?
        .trim();
    if body.as_bytes().contains(&quote.unwrap_or(b'"'))
        || body.contains(['&', '{', '}'])
        || body.contains("<?")
    {
        return None;
    }
    Some(match quote {
        Some(_) => body.to_owned(),
        None => format!("\"{body}\""),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze_open;
    use lsp_types::Position;

    fn formatted(source: &str, selection: Option<Range>) -> String {
        let document = Document::new("/template.php".into(), 1, source.into());
        let analysis = analyze_open(source.as_bytes(), true);
        assert!(analysis.parse_error.is_none(), "{:?}", analysis.parse_error);
        let options = FormattingOptions {
            tab_size: 4,
            insert_spaces: true,
            ..Default::default()
        };
        let mut edits = format(&document, &analysis, &options, selection);
        edits.sort_unstable_by_key(|edit| (edit.range.start, edit.range.end));
        let mut result = source.to_owned();
        for edit in edits.into_iter().rev() {
            if let Some(selection) = selection {
                assert!(edit.range.start >= selection.start && edit.range.end <= selection.end);
            }
            result.replace_range(
                document.offset(edit.range.start)..document.offset(edit.range.end),
                &edit.new_text,
            );
        }
        result
    }

    #[test]
    fn formats_static_tags_styles_and_scripts_idempotently() {
        let source = r#"<p  id  = "sample"  style = "color:red"  >🙂  text</p>
<style>p{margin:0}</style>
<script>const  value={x:1};console.log(value.x)</script>
<?php echo "PHP"; ?>
"#;
        let result = formatted(source, None);
        assert!(
            result.contains(r#"<p id="sample" style="color: red;">🙂  text</p>"#),
            "{result}"
        );
        assert!(
            result.contains("<style>\np {\n    margin: 0;\n}\n</style>"),
            "{result}"
        );
        assert!(result.contains("const value = { x: 1 };"), "{result}");
        assert!(result.contains("console.log(value.x);"), "{result}");
        assert!(result.ends_with("<?php echo \"PHP\"; ?>\n"));
        assert_eq!(formatted(&result, None), result);
    }

    #[test]
    fn formats_selected_quoted_style_around_a_known_echo() {
        let source = r#"<p  id='keep' style="color:<?= 'r' . 'ed' ?>;width:1px;">🙂</p>
<p style="color:<?= $color ?>;width:1px;">dynamic</p>"#;
        let doc = Document::new("/template.php".into(), 1, source.into());
        let before = "color:<?= 'r' . 'ed' ?>";
        let after = "color: <?= 'r' . 'ed' ?>";
        let start = source.find(before).unwrap();
        let selection = Range::new(doc.position(start), doc.position(start + before.len()));
        let result = formatted(source, Some(selection));
        assert_eq!(result, source.replacen(before, after, 1));
        let doc = Document::new("/template.php".into(), 1, result.clone());
        let selection = Range::new(doc.position(start), doc.position(start + after.len()));
        assert_eq!(formatted(&result, Some(selection)), result);
        let whole = formatted(source, None);
        assert!(whole.contains(after), "{whole}");
        assert!(whole.contains("width: 1px;"), "{whole}");
        assert!(whole.contains("color:<?= $color ?>;width:1px;"), "{whole}");
        assert_eq!(formatted(&whole, None), whole);
    }

    #[test]
    fn formats_real_raw_elements_after_similarly_named_tags() {
        let source = r#"<script_widget>unparsed  text</script_widget>
<style:sample>p{margin:0}</style:sample>
<script>const  value=<?= "12" ?>+1;</script/>
<style>p{color:red}</style>
"#;
        let expected = r#"<script_widget>unparsed  text</script_widget>
<style:sample>p{margin:0}</style:sample>
<script>
const value = <?= "12" ?> + 1;
</script/>
<style>
p {
    color: red;
}
</style>
"#;
        let result = formatted(source, None);
        assert_eq!(result, expected);
        assert_eq!(formatted(&result, None), result);
    }

    #[test]
    fn formats_unquoted_styles_and_recognizes_classic_script_types() {
        let source = r#"<p style=color:red id=sample>🙂</p>
<script type=TEXT/JSCRIPT>const  legacy=1</script>
<script type type=application/json>const  classic=2</script>
<script type="text/javascript; charset=utf-8">const  data=3</script>
<script type=application/json>{"key":1}</script>
"#;
        let expected = r#"<p style="color: red;" id=sample>🙂</p>
<script type=TEXT/JSCRIPT>
const legacy = 1;
</script>
<script type type=application/json>
const classic = 2;
</script>
<script type="text/javascript; charset=utf-8">const  data=3</script>
<script type=application/json>{"key":1}</script>
"#;
        assert_eq!(formatted(source, None), expected);
        assert_eq!(formatted(expected, None), expected);
        let document = Document::new("/template.php".into(), 1, source.into());
        let start = source.find("color:red").unwrap();
        let partial = Range::new(document.position(start + 1), document.position(start + 9));
        assert_eq!(formatted(source, Some(partial)), source);
        let selection = Range::new(document.position(start), document.position(start + 9));
        assert_eq!(
            formatted(source, Some(selection)),
            source.replace("color:red", "\"color: red;\"")
        );
    }

    #[test]
    fn formats_selected_embedded_code_with_surrounding_context() {
        let source = concat!(
            "<p>🙂</p>\r\n",
            "<style>\r\n.x {\r\n    color:red;\r\n    margin:0;\r\n}\r\n</style>\r\n",
            "<script>\r\nconst  outside='🙂';\r\nconst  selected={value:1};\r\n</script>\r\n",
        );
        for (original, replacement) in [
            ("color:red;", "color: red;"),
            (
                "const  selected={value:1};",
                "const selected = { value: 1 };",
            ),
        ] {
            let select = |source: &str, needle: &str| {
                let document = Document::new("/template.php".into(), 1, source.into());
                let start = source.find(needle).unwrap();
                Range::new(
                    document.position(start),
                    document.position(start + needle.len()),
                )
            };
            let result = formatted(source, Some(select(source, original)));
            assert_eq!(result, source.replace(original, replacement));
            assert_eq!(
                formatted(&result, Some(select(&result, replacement))),
                result
            );
        }
    }

    #[test]
    fn rejects_partial_edits_that_change_script_structure() {
        let source = "<script>const text = '🙂';\nconst  other=1;\n</script>";
        let document = Document::new("/template.php".into(), 1, source.into());
        let start = source.find('\'').unwrap();
        let selection = Range::new(document.position(start - 1), document.position(start + 1));
        assert!(formatted(source, None).contains("\"🙂\""));
        assert_eq!(formatted(source, Some(selection)), source);
    }

    #[test]
    fn formats_around_literal_php_echoes_without_editing_them() {
        let source = r#"<style>.item-<?= 12 ?>{color:<?= 'red' ?>;margin:0}</style>
<script>const  message="<?= 'ready' ?>";const  result=<?= 42 ?>+1;</script>
"#;
        let expected = r#"<style>
.item-<?= 12 ?> {
    color: <?= 'red' ?>;
    margin: 0;
}
</style>
<script>
const message = "<?= 'ready' ?>";
const result = <?= 42 ?> + 1;
</script>
"#;
        let result = formatted(source, None);
        assert_eq!(result, expected);
        assert_eq!(formatted(&result, None), result);

        let document = Document::new("/template.php".into(), 1, source.into());
        let start = source.find("const  result").unwrap();
        let end = source.find("</script>").unwrap();
        let selection = Range::new(document.position(start), document.position(end));
        let partial = formatted(source, Some(selection));
        assert_eq!(
            partial,
            source.replace(
                "const  result=<?= 42 ?>+1;",
                "\nconst result = <?= 42 ?> + 1;\n"
            )
        );
    }

    #[test]
    fn preserves_close_tag_line_breaks_and_rejects_ambiguous_echoes() {
        for newline in ["\n", "\r\n", "\r"] {
            let source = format!("<script>const  value=<?= 42 ?>{newline}+1;</script>");
            let result = formatted(&source, None);
            assert!(
                result.contains(&format!("<?= 42 ?>{newline} + 1;")),
                "{result:?}"
            );
            assert_eq!(formatted(&result, None), result);
        }
        for source in [
            "<script>const  x=<?= $value ?>;</script>",
            "<script>const  x=<?= $value + 1 ?>;</script>",
            "<script>const  x=<?= 2147483647 + 1 ?>;</script>",
            "<script>const  x=<?= 12 % 0 ?>;</script>",
            "<script>const  x=<?= 1 / 2 ?>;</script>",
            "<script>const  x=<?= true ?>;</script>",
            r#"<script>const  x="<?= "\541" ?>";</script>"#,
            r#"<script>const  x="<?= "\x3c" ?>";</script>"#,
            "<script>const  x=\"<?= <<<TEXT\n\\541\nTEXT ?>\";</script>",
            "<script>const  x=<?= function_exists('x') ?>;</script>",
            "<script>const  x=<?= '' ?>;</script>",
            "<style>x{color:<?= 'red', 'blue' ?>}</style>",
            "<script>const  x=1; <?php echo 2; ?> </script>",
            "<script>const  x='</scr<?= 'ipt' ?>>';</script>",
        ] {
            assert_eq!(formatted(source, None), source);
        }
    }

    #[test]
    fn formats_javascript_around_php_json_values() {
        let source = r#"<script>const  bootstrap=<?= json_encode($state, JSON_HEX_TAG | JSON_THROW_ON_ERROR) ?>;
mount(<?= \json_encode($props, flags: \JSON_HEX_TAG | \JSON_THROW_ON_ERROR) ?>, {items:[<?= \json_encode($item, 4194305) ?>]});
function data(){return <?= \json_encode($value, 4194305) ?>;}</script>"#;
        let result = formatted(source, None);
        assert!(
            result.contains("const bootstrap = <?= json_encode("),
            "{result}"
        );
        assert!(result.contains("mount(<?= \\json_encode("), "{result}");
        assert!(result.contains("items: [<?= \\json_encode("), "{result}");
        assert!(result.contains("    return <?= \\json_encode("), "{result}");
        assert_eq!(formatted(&result, None), result);
        let php = |text: &str| {
            text.split("<?=")
                .skip(1)
                .map(|piece| piece.split_once("?>").unwrap().0.to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(php(source), php(&result));

        let source = "<?php namespace Demo; use function json_encode as encode; use const JSON_HEX_TAG as TAG, JSON_THROW_ON_ERROR as FAIL; ?>"
            .to_owned()
            + "\r\n<script>\r\nconst  unchanged=\"🙂\";\r\n"
            + "const  selected=<?= encode($state, TAG | FAIL) ?>;\r\n</script>";
        let selection = |text: &str| {
            let doc = Document::new("/template.php".into(), 1, text.into());
            let start = text
                .find("const  selected")
                .or_else(|| text.find("const selected"))
                .unwrap();
            Range::new(
                doc.position(start),
                doc.position(start + text[start..].find('\r').unwrap()),
            )
        };
        let result = formatted(&source, Some(selection(&source)));
        assert_eq!(
            result,
            source.replace("const  selected=", "const selected = ")
        );
        assert_eq!(formatted(&result, Some(selection(&result))), result);
    }

    #[test]
    fn leaves_unverified_json_projections_untouched() {
        let json = r"<?= \json_encode($value, \JSON_HEX_TAG | \JSON_THROW_ON_ERROR) ?>";
        for script in [
            format!("const  text='{json}';"),
            format!("const  regexp=/{json}/;"),
            format!("// {json}\nconst  next=1;"),
            format!("const  x=before{json};"),
            format!("const  x={json}.member;"),
            format!("const  x=2**{json};"),
            format!("const  x=()=>{json};"),
            format!("const  {json}=1;"),
            format!("const  existing='__php_analyzer_json_value_0__'; const  x={json};"),
            r"const  x=<?= \json_encode($value) ?>;".to_owned(),
            r"const  x=<?= \json_encode($value, \JSON_HEX_TAG) ?>;".to_owned(),
            r"const  x=<?= \json_encode($value, \JSON_THROW_ON_ERROR) ?>;".to_owned(),
            r"const  x=<?= \json_encode($value, \JSON_HEX_TAG | \JSON_THROW_ON_ERROR | $flags) ?>;"
                .to_owned(),
            r"const  x=<?= \json_encode($value, 4194305, 0) ?>;".to_owned(),
        ] {
            let source = format!("<script>{script}</script>");
            assert_eq!(formatted(&source, None), source);
        }
        for source in [
            r"<?php namespace View; ?><script>const  x=<?= json_encode($value, \JSON_HEX_TAG | \JSON_THROW_ON_ERROR) ?>;</script>".to_owned(),
            r"<?php namespace V; use const Other\JSON_HEX_TAG; ?><script>const  x=<?= \json_encode($value, JSON_HEX_TAG | \JSON_THROW_ON_ERROR) ?>;</script>".to_owned(),
            format!("<script type=application/json>{{\"data\":{json}}}</script>"),
            format!("<style>p{{color:{json}}}</style>"),
        ] {
            assert_eq!(formatted(&source, None), source);
        }
    }

    #[test]
    fn formats_selected_script_and_style_around_constant_expressions() {
        let source = concat!(
            "<script>\r\nconst  untouched=\"🙂\";\r\n",
            "const  chosen=<?= (0x10 + 0b10) * 3 ?>+1;\r\n</script>\r\n",
            "<style>\r\n.sample {\r\n    color:<?= ('r' . \"\\x65d\") ?>;\r\n",
            "    margin:0;\r\n}\r\n</style>\r\n",
        );
        for (before, after) in [
            (
                "const  chosen=<?= (0x10 + 0b10) * 3 ?>+1;",
                "const chosen = <?= (0x10 + 0b10) * 3 ?> + 1;",
            ),
            (
                r#"color:<?= ('r' . "\x65d") ?>;"#,
                r#"color: <?= ('r' . "\x65d") ?>;"#,
            ),
        ] {
            let select = |text: &str, item: &str| {
                let document = Document::new("/template.php".into(), 1, text.into());
                let start = text.find(item).unwrap();
                Range::new(
                    document.position(start),
                    document.position(start + item.len()),
                )
            };
            let result = formatted(source, Some(select(source, before)));
            assert_eq!(result, source.replace(before, after));
            assert_eq!(formatted(&result, Some(select(&result, after))), result);
        }
        let octal = "<script>const  x=<?= 012 ?>;</script>";
        assert!(formatted(octal, None).contains("const x = <?= 012 ?>;"));
    }

    #[test]
    fn protects_dynamic_regions_and_raw_text() {
        let source = r#"<script type="application/json">{"key":1}</script>
<script nonce="<?= $nonce ?>">const  fixed=1</script>
<script>const  dynamic=<?= $value ?>;</script>
<style>p{color:<?= $color ?>}</style>
<textarea><p  id  = "unparsed">x</p></textarea>
<p  style="color:<?= $color ?>"  id="dynamic">x</p>
<iframe><p  id = "fallback">x</p></iframe>
"#;
        assert_eq!(formatted(source, None), source);
        let document = "<p  id = 'keep'>🙂</p>\n<style>p{color:red}</style>\n";
        let complete = Range::new(Position::new(1, 0), Position::new(2, 0));
        let result = formatted(document, Some(complete));
        assert!(result.starts_with("<p  id = 'keep'>🙂</p>"));
        assert!(result.contains("    color: red;"));

        let line_sensitive = "<style>p{margin:0}</style><?php echo __LINE__; ?>";
        assert_eq!(formatted(line_sensitive, None), line_sensitive);
    }
}

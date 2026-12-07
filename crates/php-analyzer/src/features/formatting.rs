//! Whitespace formatting with a lexical equivalence check.

use lsp_server::{Request, Response};
use lsp_types::request::Request as _;
use lsp_types::{
    DocumentFormattingParams, DocumentRangeFormattingParams, FormattingOptions, Range, TextEdit,
    request as r,
};
use php_lexer::{Token, TokenKind as K};
use php_parser::{FormattingSyntax, TokenRole};

use crate::{
    analysis::AnalysisOptions,
    document::Document,
    features::{null, ok, params},
    server::Server,
};

pub fn handle(server: &mut Server, request: &Request) -> Option<Response> {
    let (uri, options, range) = match request.method.as_str() {
        r::Formatting::METHOD => {
            let Some(input) = params::<DocumentFormattingParams>(request) else {
                return Some(null(request));
            };
            (input.text_document.uri, input.options, None)
        }
        r::RangeFormatting::METHOD => {
            let Some(input) = params::<DocumentRangeFormattingParams>(request) else {
                return Some(null(request));
            };
            (input.text_document.uri, input.options, Some(input.range))
        }
        _ => return None,
    };
    let edits = server.path_for(&uri).and_then(|path| {
        let analysis = server.analyses.get(&path)?;
        let document = server.documents.get(&path)?;
        let syntax = analysis.formatting_syntax.as_deref()?;
        let mut edits = format(
            document,
            &analysis.tokens,
            syntax,
            &options,
            range,
            analysis.options,
            server.config.formatting_layout,
        );
        if server.config.formatting_embedded {
            edits.extend(super::embedded_formatting::format(
                document, analysis, &options, range,
            ));
            edits.sort_unstable_by_key(|edit| (edit.range.start, edit.range.end));
        }
        Some(edits)
    });
    Some(ok(request, edits))
}

fn format(
    document: &Document,
    tokens: &[Token],
    syntax: &FormattingSyntax,
    options: &FormattingOptions,
    range: Option<Range>,
    analysis: AnalysisOptions,
    layout: bool,
) -> Vec<TextEdit> {
    let text = &document.text;
    let bytes = text.as_bytes();
    if tokens.iter().any(|token| token.kind == K::HaltCompiler) {
        return Vec::new();
    }
    // Preserve observable output in templates and the value of __LINE__.
    let layout = layout
        && !tokens.iter().any(|token| {
            matches!(
                token.kind,
                K::Line | K::InlineHtml | K::CloseTag | K::OpenTagWithEcho
            )
        });
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let (start, end) = range.map_or((0, text.len()), |range| {
        (document.offset(range.start), document.offset(range.end))
    });
    let indent = if options.insert_spaces {
        " ".repeat(options.tab_size.clamp(1, 16) as usize)
    } else {
        "\t".to_owned()
    };
    let significant: Vec<_> = tokens
        .iter()
        .filter(|token| token.kind != K::Whitespace)
        .collect();
    let mut delimiters: Vec<(Indent, usize)> = Vec::new();
    let mut php = false;
    let mut opaque = false;
    let mut changes = Vec::new();
    let mut roles = syntax.token_roles.iter().copied().peekable();
    let mut statements = syntax.statement_starts.iter().copied().peekable();
    let mut line_gaps = syntax.line_gaps.iter().peekable();
    let mut tight_list_gaps = syntax.tight_list_gaps.iter().copied().peekable();
    let mut inline_list_opens = syntax.inline_list_opens.iter().copied().peekable();
    let mut inheritance_lists = syntax.inheritance_lists.iter().copied().peekable();
    let mut boolean_breaks = syntax.boolean_breaks.iter().peekable();
    let mut role_at = |offset| {
        while roles.next_if(|&(start, _)| start < offset).is_some() {}
        roles
            .next_if(|&(start, _)| start == offset)
            .map(|(_, role)| role)
    };
    let mut right_role = significant.first().and_then(|token| role_at(token.start));
    for pair in significant.windows(2) {
        let [left, right] = pair else { unreachable!() };
        if right.start > end {
            break;
        }
        let left_role = right_role;
        right_role = role_at(right.start);
        let left = spacing_token(left, left_role);
        let right = spacing_token(right, right_role);
        match left.kind {
            K::OpenTag | K::OpenTagWithEcho => php = true,
            K::CloseTag => php = false,
            K::StartHeredoc | K::Char(b'"' | b'`') => opaque = !opaque,
            K::EndHeredoc => opaque = false,
            _ => {}
        }
        if !php || opaque {
            continue;
        }
        let opens = match left_role {
            Some(TokenRole::BlockColon(close)) => Some(Indent::Alternative(close)),
            Some(TokenRole::CaseSeparator) => Some(Indent::Case),
            _ => closing_delimiter(left.kind).map(Indent::Until),
        };
        if let Some(close) = opens {
            let inline = layout && left.kind == K::Char(b'(') && {
                while inline_list_opens
                    .next_if(|&offset| offset < left.start)
                    .is_some()
                {}
                inline_list_opens.next_if_eq(&left.start).is_some()
            };
            let depth = delimiters.last().map_or(0, |&(_, depth)| depth);
            delimiters.push((close, depth + usize::from(!inline)));
        } else if delimiters.last().map(|&(close, _)| close)
            == Some(closing_indent(left.kind, left_role))
        {
            delimiters.pop();
        }
        if matches!(
            (right_role, delimiters.last()),
            (
                Some(TokenRole::AlternativeBranch),
                Some((Indent::Alternative(K::Endif), _))
            ) | (
                Some(TokenRole::CaseLabel | TokenRole::SwitchClose),
                Some((Indent::Case, _))
            )
        ) {
            delimiters.pop();
        }
        let gap = &text[left.end..right.start];
        let statement_start = layout && {
            while statements.next_if(|&offset| offset < right.start).is_some() {}
            statements.peek() == Some(&right.start)
        };
        let inheritance_level = layout && {
            while inheritance_lists
                .next_if(|&(_, end)| end <= right.start)
                .is_some()
            {}
            inheritance_lists
                .peek()
                .is_some_and(|&(start, _)| start <= right.start)
        };
        let levels = usize::from(inheritance_level)
            + match delimiters.as_slice() {
                [parents @ .., (close, depth)] => {
                    if *close == closing_indent(right.kind, right_role) {
                        parents.last().map_or(0, |&(_, depth)| depth)
                    } else {
                        *depth
                    }
                }
                [] => 0,
            };
        if layout {
            let token_gap = (left.end, right.start);
            while boolean_breaks
                .next_if(|edit| edit.after.1 < right.start)
                .is_some()
            {}
            if let Some(edit) = boolean_breaks.peek()
                && start <= edit.before.0
                && edit.after.1 <= end
                && (token_gap == edit.before || token_gap == edit.after)
            {
                let break_here = (token_gap == edit.before) == edit.leading;
                let replacement = if break_here {
                    format!("{newline}{}", indent.repeat(levels))
                } else {
                    " ".to_owned()
                };
                if gap != replacement {
                    changes.push((left.end, right.start, replacement));
                }
                continue;
            }
            while tight_list_gaps.next_if(|&gap| gap < token_gap).is_some() {}
            if tight_list_gaps.next_if_eq(&token_gap).is_some() && left.end >= start {
                changes.push((left.end, right.start, String::new()));
                continue;
            }
            while line_gaps.next_if(|gap| gap.before < right.start).is_some() {}
            let line_gap = if left.kind == K::OpenTag && left.start == 0 {
                Some((left.start + left.text(bytes).trim_ascii_end().len(), true))
            } else if left.kind == K::DocComment
                && syntax.first_header_statement == Some(right.start)
            {
                Some((left.end, true))
            } else {
                // The separator follows any same-line trailing comment.
                let trailing_comment = right.kind == K::Comment && !gap.contains('\n');
                line_gaps
                    .next_if(|line_gap| {
                        left.end >= line_gap.after
                            && right.start <= line_gap.before
                            && !(trailing_comment && right.start < line_gap.before)
                    })
                    .map(|gap| (left.end, gap.blank_line))
            };
            if let Some((from, blank_line)) = line_gap
                && from >= start
            {
                let replacement = format!(
                    "{}{}",
                    newline.repeat(1 + usize::from(blank_line)),
                    indent.repeat(levels)
                );
                if text[from..right.start] != replacement {
                    changes.push((from, right.start, replacement));
                }
                continue;
            }
        }
        if layout
            && left.end >= start
            && let Some(replacement) = layout_gap(
                &left,
                &right,
                left_role,
                right_role,
                statement_start,
                gap,
                bytes,
            )
        {
            let replacement = match replacement {
                LayoutGap::Newline => format!("{newline}{}", indent.repeat(levels)),
                LayoutGap::Space => " ".to_owned(),
            };
            if replacement != gap {
                changes.push((left.end, right.start, replacement));
            }
            continue;
        }
        if options.trim_trailing_whitespace == Some(true) {
            trim_lines(gap, left.end, start, end, &mut changes);
        }
        if right.kind == K::CloseTag {
            continue;
        }
        let (edit_start, replacement) = if let Some(line_end) = gap.rfind('\n') {
            (left.end + line_end + 1, Some(indent.repeat(levels)))
        } else if matches!(left.kind, K::OpenTag) && left.text(bytes).ends_with(b"\n") {
            (left.end, Some(indent.repeat(levels)))
        } else {
            (
                left.end,
                spacing(left.kind, right.kind, left_role, right_role).map(str::to_owned),
            )
        };
        if edit_start >= start
            && let Some(replacement) = replacement
            && replacement != text[edit_start..right.start]
        {
            changes.push((edit_start, right.start, replacement));
        }
    }
    if range.is_none()
        && let Some(last) = significant.last()
        && (php || matches!(last.kind, K::OpenTag | K::OpenTagWithEcho))
        && !matches!(last.kind, K::CloseTag | K::InlineHtml)
        && !opaque
    {
        let tail = &text[last.end..];
        let mut replacement = tail.to_owned();
        if options.trim_trailing_whitespace == Some(true) {
            let mut trimmed = String::new();
            for line in tail.split_inclusive('\n') {
                if let Some(body) = line.strip_suffix("\r\n") {
                    trimmed.push_str(body.trim_end_matches([' ', '\t']));
                    trimmed.push_str("\r\n");
                } else if let Some(body) = line.strip_suffix('\n') {
                    trimmed.push_str(body.trim_end_matches([' ', '\t']));
                    trimmed.push('\n');
                } else {
                    trimmed.push_str(line.trim_end_matches([' ', '\t']));
                }
            }
            replacement = trimmed;
        }
        if options.trim_final_newlines == Some(true)
            && let Some(first) = replacement.find('\n')
        {
            replacement.truncate(first + 1);
        }
        if options.insert_final_newline == Some(true) && !replacement.ends_with('\n') {
            replacement.push_str(newline);
        }
        if replacement != tail {
            changes.push((last.end, text.len(), replacement));
        }
    }
    if changes.is_empty() {
        return Vec::new();
    }
    let mut preview = String::with_capacity(text.len());
    let mut cursor = 0;
    for (start, end, replacement) in &changes {
        preview.push_str(&text[cursor..*start]);
        preview.push_str(replacement);
        cursor = *end;
    }
    preview.push_str(&text[cursor..]);
    let (preview_tokens, _) = php_parser::tokenize_for_editor(
        preview.as_bytes(),
        analysis.short_tags,
        analysis.grammar_target(),
    );
    let line = |token: &Token| if layout { 0 } else { token.line };
    let same_tokens = significant
        .iter()
        .map(|token| {
            (
                token.kind,
                significant_text(token, bytes, layout),
                line(token),
            )
        })
        .eq(preview_tokens
            .iter()
            .filter(|token| token.kind != K::Whitespace)
            .map(|token| {
                (
                    token.kind,
                    significant_text(token, preview.as_bytes(), layout),
                    line(token),
                )
            }));
    if !same_tokens {
        return Vec::new();
    }
    changes
        .into_iter()
        .map(|(start, end, new_text)| TextEdit {
            range: Range::new(document.position(start), document.position(end)),
            new_text,
        })
        .collect()
}

fn significant_text<'a>(token: &Token, bytes: &'a [u8], layout: bool) -> &'a [u8] {
    let text = token.text(bytes);
    if layout && token.kind == K::OpenTag {
        text.trim_ascii_end()
    } else {
        text
    }
}

fn spacing_token(token: &Token, role: Option<TokenRole>) -> Token {
    let kind = match role {
        Some(TokenRole::BraceOffsetOpen) => K::Char(b'['),
        Some(TokenRole::BraceOffsetClose) => K::Char(b']'),
        _ => token.kind,
    };
    Token { kind, ..*token }
}

enum LayoutGap {
    Newline,
    Space,
}

fn layout_gap(
    left: &Token,
    right: &Token,
    left_role: Option<TokenRole>,
    right_role: Option<TokenRole>,
    statement_start: bool,
    gap: &str,
    bytes: &[u8],
) -> Option<LayoutGap> {
    use TokenRole::*;
    let same_line = !gap.contains('\n');
    if same_line
        && (left.kind == K::DocComment
            || left.kind == K::Comment && left.text(bytes).starts_with(b"/*"))
        && (statement_start
            || matches!(
                right_role,
                Some(BlockClose | SwitchClose | CaseLabel | AlternativeEnd | AlternativeBranch)
            ))
    {
        return Some(LayoutGap::Newline);
    }
    if same_line && right.kind == K::Comment && !matches!(left.kind, K::Comment | K::DocComment) {
        return Some(
            if matches!(
                left_role,
                Some(DeclarationOpen | InlineBodyOpen | BlockOpen | CaseSeparator | BlockColon(_))
            ) {
                LayoutGap::Newline
            } else {
                LayoutGap::Space
            },
        );
    }
    if matches!(left.kind, K::OpenTag | K::Comment | K::DocComment)
        || matches!(right.kind, K::Comment | K::DocComment)
    {
        return None;
    }
    if right_role == Some(DeclarationOpen) {
        return Some(LayoutGap::Newline);
    }
    if right_role == Some(InlineBodyOpen)
        || left_role == Some(BlockClose)
            && !statement_start
            && matches!(
                right.kind,
                K::Else | K::Elseif | K::Catch | K::Finally | K::While
            )
    {
        return Some(LayoutGap::Space);
    }
    if same_line
        && (statement_start
            || matches!(
                left_role,
                Some(DeclarationOpen | InlineBodyOpen | BlockOpen | CaseSeparator | BlockColon(_))
            )
            || matches!(
                right_role,
                Some(BlockClose | SwitchClose | CaseLabel | AlternativeBranch | AlternativeEnd)
            ))
    {
        return Some(LayoutGap::Newline);
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Indent {
    Until(K),
    Alternative(K),
    Case,
}

fn closing_indent(kind: K, role: Option<TokenRole>) -> Indent {
    match role {
        Some(TokenRole::AlternativeEnd) => Indent::Alternative(kind),
        Some(TokenRole::SwitchClose) if kind == K::Endswitch => Indent::Alternative(kind),
        _ => Indent::Until(kind),
    }
}

fn closing_delimiter(kind: K) -> Option<K> {
    match kind {
        K::Char(b'{') => Some(K::Char(b'}')),
        K::Char(b'(') => Some(K::Char(b')')),
        K::Char(b'[') | K::Attribute => Some(K::Char(b']')),
        _ => None,
    }
}

fn trim_lines(
    gap: &str,
    mut offset: usize,
    start: usize,
    end: usize,
    changes: &mut Vec<(usize, usize, String)>,
) {
    for line in gap.split_inclusive('\n') {
        if let Some(body) = line.strip_suffix('\n') {
            let body = body.strip_suffix('\r').unwrap_or(body);
            let from = offset + body.trim_end_matches([' ', '\t']).len();
            let to = offset + body.len();
            if from < to && from >= start && to <= end {
                changes.push((from, to, String::new()));
            }
        }
        offset += line.len();
    }
}

fn spacing(
    left: K,
    right: K,
    left_role: Option<TokenRole>,
    right_role: Option<TokenRole>,
) -> Option<&'static str> {
    use TokenRole::*;
    if matches!(
        left,
        K::Comment | K::DocComment | K::OpenTag | K::OpenTagWithEcho
    ) || matches!(right, K::Comment | K::DocComment)
    {
        return None;
    }
    if matches!(left_role, Some(CompactDeclare | ImportGroupOpen))
        || matches!(
            right_role,
            Some(CompactDeclare | ImportGroupOpen | ImportGroupClose | BraceOffsetOpen)
        )
    {
        return Some("");
    }
    if matches!(right, K::Char(b';' | b',' | b')' | b']'))
        || matches!(
            left,
            K::Char(b'(' | b'[')
                | K::ObjectOperator
                | K::NullsafeObjectOperator
                | K::PaamayimNekudotayim
        )
        || matches!(
            right,
            K::ObjectOperator | K::NullsafeObjectOperator | K::PaamayimNekudotayim
        )
    {
        return Some("");
    }
    // A pair of adjacent signs can become an increment or decrement.
    if left_role == Some(Prefix)
        && matches!(left, K::Char(b'+' | b'-'))
        && matches!(right, K::Char(b'+' | b'-') | K::Inc | K::Dec)
    {
        return Some(" ");
    }
    if matches!(
        left_role,
        Some(Prefix | CompoundType | ShortTernaryQuestion)
    ) || matches!(
        right_role,
        Some(
            CompoundType
                | TypeOrArgumentColon
                | ShortTernaryColon
                | ArgumentsOpen
                | BlockColon(_)
                | CaseSeparator
        )
    ) {
        return Some("");
    }
    if matches!(
        left_role,
        Some(
            Infix
                | TypeOrArgumentColon
                | ShortTernaryColon
                | BlockColon(_)
                | CaseSeparator
                | HeaderKeyword
                | Modifier
        )
    ) || matches!(
        right_role,
        Some(Infix | ShortTernaryQuestion | ClosureParametersOpen | ClosureUse)
    ) || right_role == Some(Prefix) && matches!(left, K::Function | K::Fn)
        || binary_operator(left)
        || binary_operator(right)
        || left == K::Char(b'}')
            && matches!(
                right,
                K::Else | K::Elseif | K::Catch | K::Finally | K::While
            )
        || matches!(
            left,
            K::Return | K::Throw | K::Echo | K::Print | K::Yield | K::YieldFrom | K::New
        )
        || matches!(left, K::Char(b',' | b';'))
        || right == K::Char(b'{')
        || right == K::Char(b'(')
            && matches!(
                left,
                K::If | K::Elseif | K::For | K::Foreach | K::While | K::Switch | K::Catch
            )
    {
        return Some(" ");
    }
    None
}

fn binary_operator(kind: K) -> bool {
    matches!(
        kind,
        K::Char(b'=' | b'*' | b'/' | b'%' | b'.' | b'<' | b'>' | b'^')
            | K::DoubleArrow
            | K::Coalesce
            | K::BooleanAnd
            | K::BooleanOr
            | K::LogicalAnd
            | K::LogicalOr
            | K::LogicalXor
            | K::Instanceof
            | K::IsIdentical
            | K::IsNotIdentical
            | K::IsEqual
            | K::IsNotEqual
            | K::IsSmallerOrEqual
            | K::IsGreaterOrEqual
            | K::Spaceship
            | K::Sl
            | K::Sr
            | K::Pow
            | K::PlusEqual
            | K::MinusEqual
            | K::MulEqual
            | K::DivEqual
            | K::ConcatEqual
            | K::ModEqual
            | K::AndEqual
            | K::OrEqual
            | K::XorEqual
            | K::SlEqual
            | K::SrEqual
            | K::CoalesceEqual
            | K::PowEqual
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use lsp_types::Position;

    fn format_test(
        document: &Document,
        options: &FormattingOptions,
        range: Option<Range>,
    ) -> Vec<TextEdit> {
        format_mode(document, options, range, false)
    }

    fn format_mode(
        document: &Document,
        options: &FormattingOptions,
        range: Option<Range>,
        layout: bool,
    ) -> Vec<TextEdit> {
        let analysis = crate::analysis::analyze_open(document.text.as_bytes(), true);
        assert!(analysis.parse_error.is_none(), "{:?}", analysis.parse_error);
        format(
            document,
            &analysis.tokens,
            analysis.formatting_syntax.as_deref().unwrap(),
            options,
            range,
            analysis.options,
            layout,
        )
    }

    #[test]
    fn lays_out_declarations_and_statement_lists() {
        let source = "<?php
class Accumulator{private int $value=0;function run(
int $limit,
):int
{for($i=0;$i<$limit;$i++){$this->value+=$i;}while(false){}return $this->value;}}
function callback(): Closure{return function($x)
{return $x*2;};}
";
        let expected = "<?php

class Accumulator
{
    private int $value = 0;
    function run(
        int $limit,
    ): int {
        for ($i = 0; $i < $limit; $i++) {
            $this->value += $i;
        }
        while (false) {
        }
        return $this->value;
    }
}
function callback(): Closure
{
    return function ($x) {
        return $x * 2;
    };
}
";
        let options = FormattingOptions {
            tab_size: 4,
            insert_spaces: true,
            trim_trailing_whitespace: Some(true),
            ..Default::default()
        };
        for newline in ["\n", "\r\n"] {
            let source = source.replace('\n', newline);
            let document = Document::new("/layout.php".into(), 1, source.clone());
            let mut result = source;
            for edit in format_mode(&document, &options, None, true)
                .into_iter()
                .rev()
            {
                result.replace_range(
                    document.offset(edit.range.start)..document.offset(edit.range.end),
                    &edit.new_text,
                );
            }
            assert_eq!(result, expected.replace('\n', newline));
            let formatted = Document::new("/layout.php".into(), 2, result);
            assert!(format_mode(&formatted, &options, None, true).is_empty());
        }
    }

    #[test]
    fn splits_multiline_lists_at_their_own_separators() {
        let source = r"<?php
#[Example('a',
'b', 'c')]
function total(int $a,
int $b, int $c): int {return $a+$b+$c;}
$value=total(a: 1, // first
b: 2
, c: 3,);
$callback=function($value) use ($left,
&$right, $value2){return $value+$left+$right+$value2;};
$arrow=fn($x,
$y)=>[$x, $y];
";
        let expected = r"<?php

#[Example(
        'a',
        'b',
        'c'
    )]
function total(
    int $a,
    int $b,
    int $c
): int {
    return $a + $b + $c;
}
$value = total(
    a: 1, // first
    b: 2,
    c: 3,
);
$callback = function ($value) use (
    $left,
    &$right,
    $value2
) {
    return $value + $left + $right + $value2;
};
$arrow = fn (
    $x,
    $y
) => [$x, $y];
";
        let options = FormattingOptions {
            tab_size: 4,
            insert_spaces: true,
            ..Default::default()
        };
        let document = Document::new("/lists.php".into(), 1, source.into());
        let mut result = source.to_owned();
        for edit in format_mode(&document, &options, None, true)
            .into_iter()
            .rev()
        {
            result.replace_range(
                document.offset(edit.range.start)..document.offset(edit.range.end),
                &edit.new_text,
            );
        }
        assert_eq!(result, expected);
        let formatted = Document::new("/lists.php".into(), 2, result);
        assert!(format_mode(&formatted, &options, None, true).is_empty());
    }

    #[test]
    fn nested_newlines_do_not_split_an_inline_call() {
        let source = "<?php\nrun([\n1, 2,\n], function(){return 3;}, 'done');\n";
        let options = FormattingOptions {
            tab_size: 4,
            insert_spaces: true,
            ..Default::default()
        };
        let document = Document::new("/inline-list.php".into(), 1, source.into());
        let mut result = source.to_owned();
        for edit in format_mode(&document, &options, None, true)
            .into_iter()
            .rev()
        {
            result.replace_range(
                document.offset(edit.range.start)..document.offset(edit.range.end),
                &edit.new_text,
            );
        }
        assert_eq!(
            result,
            "<?php\n\nrun([\n    1, 2,\n], function () {\n    return 3;\n}, 'done');\n"
        );
        let formatted = Document::new("/inline-list.php".into(), 2, result);
        assert!(format_mode(&formatted, &options, None, true).is_empty());
    }

    #[test]
    fn wraps_control_headers_and_inheritance_at_grammar_boundaries() {
        let source = "<?php
interface Combined extends Left, // first
Right, Last {}
class Runner implements Combined
, Other{}
$worker = new class implements Left,
Right {};
if (true &&
false){echo 1;} elseif (false ||
true){echo 2;}
for ($i=0;
$i<2; $i++){echo $i;}
while (predicate(
1,
2
)) {break;}
do {break;} while (true &&
false);
switch (1 +
2){case 3:break;}
";
        let expected = "<?php

interface Combined extends
    Left, // first
    Right,
    Last
{
}
class Runner implements
    Combined,
    Other
{
}
$worker = new class implements
    Left,
    Right
{
};
if (
    true &&
    false
) {
    echo 1;
} elseif (
    false ||
    true
) {
    echo 2;
}
for (
    $i = 0;
    $i < 2;
    $i++
) {
    echo $i;
}
while (predicate(
    1,
    2
)) {
    break;
}
do {
    break;
} while (
    true &&
    false
);
switch (
    1 +
    2
) {
    case 3:
        break;
}
";
        let options = FormattingOptions {
            tab_size: 4,
            insert_spaces: true,
            ..Default::default()
        };
        let document = Document::new("/headers.php".into(), 1, source.into());
        let mut result = source.to_owned();
        for edit in format_mode(&document, &options, None, true)
            .into_iter()
            .rev()
        {
            result.replace_range(
                document.offset(edit.range.start)..document.offset(edit.range.end),
                &edit.new_text,
            );
        }
        assert_eq!(result, expected);
        let document = Document::new("/headers.php".into(), 2, result);
        assert!(format_mode(&document, &options, None, true).is_empty());
    }

    #[test]
    fn preserves_comment_anchored_operator_breaks() {
        let options = FormattingOptions {
            tab_size: 4,
            insert_spaces: true,
            ..Default::default()
        };
        let source = "<?php

if (
    true // leading anchor
    && false || // trailing anchor
    true &&
    false
) {
    echo 1;
}
";
        let document = Document::new("/constraints.php".into(), 1, source.into());
        assert!(format_mode(&document, &options, None, true).is_empty());
    }

    #[test]
    fn formats_header_groups_and_preserves_attached_comments() {
        let source = r"<?php  /** File documentation. */declare ( strict_types = 1 ) ;
namespace  Example;use  Vendor\ { Alpha , Beta as Other , }; // grouped

use Vendor\Solo;use function   Vendor\make;
use const  Vendor\FLAG;/** Class documentation. */final   class Thing{public   static   function run(){return FLAG;}}
";
        let expected = r"<?php

/** File documentation. */

declare(strict_types=1);

namespace Example;

use Vendor\{Alpha, Beta as Other,}; // grouped
use Vendor\Solo;

use function Vendor\make;

use const Vendor\FLAG;

/** Class documentation. */
final class Thing
{
    public static function run()
    {
        return FLAG;
    }
}
";
        let options = FormattingOptions {
            tab_size: 4,
            insert_spaces: true,
            ..Default::default()
        };
        for newline in ["\n", "\r\n"] {
            let source = source.replace('\n', newline);
            let document = Document::new("/header.php".into(), 1, source.clone());
            let mut result = source;
            for edit in format_mode(&document, &options, None, true)
                .into_iter()
                .rev()
            {
                result.replace_range(
                    document.offset(edit.range.start)..document.offset(edit.range.end),
                    &edit.new_text,
                );
            }
            assert_eq!(result, expected.replace('\n', newline));
            let formatted = Document::new("/header.php".into(), 2, result);
            assert!(format_mode(&formatted, &options, None, true).is_empty());
        }
    }

    #[test]
    fn separates_statements_and_block_boundaries_next_to_comments() {
        let source = "<?php function a(){/* before */$x=1;/* trailing */return $x;/* end */}/* a */function b(){return 2;}\n";
        let expected = "<?php\n\nfunction a()\n{\n    /* before */\n    $x = 1; /* trailing */\n    return $x; /* end */\n} /* a */\nfunction b()\n{\n    return 2;\n}\n";
        let options = FormattingOptions {
            tab_size: 4,
            insert_spaces: true,
            ..Default::default()
        };
        let document = Document::new("/comment-layout.php".into(), 1, source.into());
        let mut result = source.to_owned();
        for edit in format_mode(&document, &options, None, true)
            .into_iter()
            .rev()
        {
            result.replace_range(
                document.offset(edit.range.start)..document.offset(edit.range.end),
                &edit.new_text,
            );
        }
        assert_eq!(result, expected);
        let formatted = Document::new("/comment-layout.php".into(), 2, result);
        assert!(format_mode(&formatted, &options, None, true).is_empty());
    }

    #[test]
    fn keeps_lines_in_sensitive_files_and_limits_layout_to_selection() {
        let options = FormattingOptions {
            tab_size: 4,
            insert_spaces: true,
            ..Default::default()
        };
        for source in [
            "<?php function line(){return __LINE__;}",
            "<p>keep</p><?php if(true){echo 1;}?>",
            "<?php echo 1; __halt_compiler(); raw bytes",
        ] {
            let document = Document::new("/protected.php".into(), 1, source.into());
            assert_eq!(
                format_mode(&document, &options, None, true),
                format_mode(&document, &options, None, false),
            );
        }

        let source = "<?php
function one(){return 1;}
function two(){return 2;}
";
        let document = Document::new("/range.php".into(), 1, source.into());
        let range = Range::new(Position::new(2, 0), Position::new(2, 25));
        let mut result = source.to_owned();
        let edits = format_mode(&document, &options, Some(range), true);
        assert!(!edits.is_empty());
        for edit in edits.into_iter().rev() {
            assert!(edit.range.start >= range.start && edit.range.end <= range.end);
            result.replace_range(
                document.offset(edit.range.start)..document.offset(edit.range.end),
                &edit.new_text,
            );
        }
        assert_eq!(
            result,
            "<?php\nfunction one(){return 1;}\nfunction two()\n{\n    return 2;\n}\n"
        );
    }

    #[test]
    fn range_indents_nested_arguments_and_arrays_using_outer_context() {
        let source = "<?php\nfunction run() {\n    return build(\n[\n1,\n2,\n],\n);\n}\n";
        let document = Document::new("/nested.php".into(), 1, source.into());
        let options = FormattingOptions {
            tab_size: 4,
            insert_spaces: true,
            ..Default::default()
        };
        let range = Range::new(Position::new(3, 0), Position::new(7, 2));
        let mut result = source.to_owned();
        for edit in format_test(&document, &options, Some(range))
            .into_iter()
            .rev()
        {
            result.replace_range(
                document.offset(edit.range.start)..document.offset(edit.range.end),
                &edit.new_text,
            );
        }
        assert_eq!(
            result,
            "<?php\nfunction run() {\n    return build(\n        [\n            1,\n            2,\n        ],\n    );\n}\n"
        );
    }

    #[test]
    fn formats_binary_operators_and_preserves_unary_signs() {
        let source = "<?php\n$x+=2*3; $y= - 4; $z=$x- -$y; echo($z>=0);";
        let doc = Document::new("/operators.php".into(), 1, source.into());
        let options = FormattingOptions::default();
        let mut result = source.to_owned();
        for edit in format_test(&doc, &options, None).into_iter().rev() {
            result.replace_range(
                doc.offset(edit.range.start)..doc.offset(edit.range.end),
                &edit.new_text,
            );
        }
        assert_eq!(
            result,
            "<?php\n$x += 2 * 3; $y = -4; $z = $x - -$y; echo ($z >= 0);"
        );
    }

    #[test]
    fn formats_punctuation_by_grammar_role_and_is_idempotent() {
        let source = "<?php
function&run  ((A & B) | C $item, ? int & ... $values) : A | C {
    $copy=& $values[0];
    $f=function(? int & $value)use(& $copy) : ? int { return $value?$copy: - --$copy; };
    $g=fn($a)=>$a ? :1;
    if($item): return choose   (value : $item, number:$f($copy)&$g(2)|1); endif;
    if($copy){}else{}
    switch($copy){case 1: break; default: break;}
    label:
    return $item;
}
";
        let expected = "<?php
function &run((A&B)|C $item, ?int &...$values): A|C {
    $copy = &$values[0];
    $f = function (?int &$value) use (&$copy): ?int { return $value ? $copy : - --$copy; };
    $g = fn ($a) => $a ?: 1;
    if ($item): return choose(value: $item, number: $f($copy) & $g(2) | 1); endif;
    if ($copy) {} else {}
    switch ($copy) {case 1: break; default: break; }
    label:
    return $item;
}
";
        let options = FormattingOptions {
            tab_size: 4,
            insert_spaces: true,
            ..Default::default()
        };
        let edits = |document: &Document| format_test(document, &options, None);
        let document = Document::new("/syntax.php".into(), 1, source.into());
        let mut result = source.to_owned();
        for edit in edits(&document).into_iter().rev() {
            result.replace_range(
                document.offset(edit.range.start)..document.offset(edit.range.end),
                &edit.new_text,
            );
        }
        assert_eq!(result, expected);
        let formatted = Document::new("/syntax.php".into(), 2, result);
        assert!(edits(&formatted).is_empty());
    }

    #[test]
    fn indents_switch_arms_and_alternative_blocks_across_template_tags() {
        let source = "<?php
if($show):
switch($value):
case 1 :
echo 1;
switch($other){
default: echo 2;
}
break;
case 2;
echo T::endif();
break;
default:
?>
<span>  keep this space  </span>
<?php
endswitch;
elseif($alt):
foreach($items as $item):
echo $item;
endforeach;
else:
echo 0;
endif;
";
        let expected = "<?php
if ($show):
    switch ($value):
        case 1:
            echo 1;
            switch ($other) {
                default: echo 2;
            }
            break;
        case 2;
            echo T::endif();
            break;
        default:
?>
<span>  keep this space  </span>
<?php
    endswitch;
elseif ($alt):
    foreach ($items as $item):
        echo $item;
    endforeach;
else:
    echo 0;
endif;
";
        let options = FormattingOptions {
            tab_size: 4,
            insert_spaces: true,
            ..Default::default()
        };
        let document = Document::new("/template.php".into(), 1, source.into());
        let mut result = source.to_owned();
        for edit in format_test(&document, &options, None).into_iter().rev() {
            result.replace_range(
                document.offset(edit.range.start)..document.offset(edit.range.end),
                &edit.new_text,
            );
        }
        assert_eq!(result, expected);
        let formatted = Document::new("/template.php".into(), 2, result);
        assert!(format_test(&formatted, &options, None).is_empty());
    }

    #[test]
    fn handles_final_whitespace_in_a_pure_php_document() {
        for (source, expected) in [
            ("<?php\r\n$x=1;   \r\n\r\n  ", "<?php\r\n$x = 1;\r\n"),
            ("<?php\n$x=1;", "<?php\n$x = 1;\n"),
        ] {
            let doc = Document::new("/test.php".into(), 1, source.into());
            let options = FormattingOptions {
                insert_final_newline: Some(true),
                trim_final_newlines: Some(true),
                trim_trailing_whitespace: Some(true),
                ..Default::default()
            };
            let mut result = source.to_owned();
            for edit in format_test(&doc, &options, None).into_iter().rev() {
                result.replace_range(
                    doc.offset(edit.range.start)..doc.offset(edit.range.end),
                    &edit.new_text,
                );
            }
            assert_eq!(result, expected);
        }
    }

    #[test]
    fn formats_selected_php_lines_without_touching_html_or_line_numbers() {
        let source = "<b> α </b><?php\nif(true){\n $x=foo( 1 ,2 );\n}\n?>\n<i>  text </i>";
        let document = Document::new("/example.php".into(), 1, source.into());
        let options = FormattingOptions {
            tab_size: 4,
            insert_spaces: true,
            ..Default::default()
        };
        let range = Range::new(Position::new(2, 0), Position::new(2, 100));
        let edits = format_test(&document, &options, Some(range));
        let mut result = source.to_owned();
        for edit in edits.into_iter().rev() {
            result.replace_range(
                document.offset(edit.range.start)..document.offset(edit.range.end),
                &edit.new_text,
            );
        }
        assert!(result.contains("if(true){\n    $x = foo(1, 2);"));
        assert!(result.ends_with("<i>  text </i>"));
        let document = Document::new("/example.php".into(), 2, result.clone());
        assert!(format_test(&document, &options, Some(range)).is_empty());
    }
}

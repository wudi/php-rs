use super::*;

/// Non-trivia token names; a leading `<?php ` tag is dropped so snippets read as code.
fn kinds(src: &str) -> Vec<String> {
    let skip = usize::from(src.starts_with("<?php "));
    tokenize(src.as_bytes())
        .iter()
        .skip(skip)
        .filter(|t| !t.is_trivia())
        .map(|t| t.kind.name().into_owned())
        .collect()
}

fn texts(src: &str) -> Vec<String> {
    tokenize(src.as_bytes())
        .iter()
        .map(|t| String::from_utf8_lossy(t.text(src.as_bytes())).into_owned())
        .collect()
}

#[test]
fn every_byte_is_in_exactly_one_token() {
    let src = "<html><?php echo \"a$b[1]{$c->d}\" . <<<X\n  hi $x\n  X;\n?>\ntail";
    assert_eq!(texts(src).concat(), src);
}

#[test]
fn inline_html_and_tags() {
    assert_eq!(
        kinds("a<?php 1 ?>b"),
        [
            "T_INLINE_HTML",
            "T_OPEN_TAG",
            "T_LNUMBER",
            "T_CLOSE_TAG",
            "T_INLINE_HTML"
        ]
    );
    assert_eq!(
        kinds("<?= 1 ?>"),
        ["T_OPEN_TAG_WITH_ECHO", "T_LNUMBER", "T_CLOSE_TAG"]
    );
}

#[test]
fn close_tag_eats_one_newline() {
    assert_eq!(texts("<?php ?>\nx"), ["<?php ", "?>\n", "x"]);
}

#[test]
fn keywords_are_case_insensitive_but_names_are_not() {
    assert_eq!(kinds("<?php ECHO Foo;"), ["T_ECHO", "T_STRING", ";"]);
    assert_eq!(
        kinds("<?php __CLASS__ __class__ __HALT_COMPILER_SUFFIX; __HALT_COMPILER();"),
        [
            "T_CLASS_C",
            "T_CLASS_C",
            "T_STRING",
            ";",
            "T_HALT_COMPILER",
            "(",
            ")",
            ";"
        ]
    );
}

#[test]
fn numbers() {
    let k = |s: &str| kinds(&format!("<?php {s}"));
    assert_eq!(k("1_000"), ["T_LNUMBER"]);
    assert_eq!(k("0x1F 0b11 0o17 017"), ["T_LNUMBER"; 4]);
    assert_eq!(k("9223372036854775807"), ["T_LNUMBER"]);
    assert_eq!(k("9223372036854775808"), ["T_DNUMBER"]);
    assert_eq!(k("0xFFFFFFFFFFFFFFFF"), ["T_DNUMBER"]);
    assert_eq!(
        k("0X7FFF_FFFF_FFFF_FFFF 0X8000_0000_0000_0000"),
        ["T_LNUMBER", "T_DNUMBER"]
    );
    assert_eq!(k("1.5 .5 1. 1e3 1E-3 1.5e+2"), ["T_DNUMBER"; 6]);
}

#[test]
fn casts_and_operators() {
    assert_eq!(
        kinds("<?php (INTEGER)$a (  FlOaT ) (void) (foo) $a |> f(...) ?-> **= ??= <=>"),
        [
            "T_INT_CAST",
            "T_VARIABLE",
            "T_DOUBLE_CAST",
            "T_VOID_CAST",
            "(",
            "T_STRING",
            ")",
            "T_VARIABLE",
            "T_PIPE",
            "T_STRING",
            "(",
            "T_ELLIPSIS",
            ")",
            "T_NULLSAFE_OBJECT_OPERATOR",
            "T_POW_EQUAL",
            "T_COALESCE_EQUAL",
            "T_SPACESHIP"
        ]
    );
}

#[test]
fn ampersand_lookahead() {
    assert_eq!(
        kinds("<?php &$a & $b & 1 &...$c"),
        [
            "T_AMPERSAND_FOLLOWED_BY_VAR_OR_VARARG",
            "T_VARIABLE",
            "T_AMPERSAND_FOLLOWED_BY_VAR_OR_VARARG",
            "T_VARIABLE",
            "T_AMPERSAND_NOT_FOLLOWED_BY_VAR_OR_VARARG",
            "T_LNUMBER",
            "T_AMPERSAND_FOLLOWED_BY_VAR_OR_VARARG",
            "T_ELLIPSIS",
            "T_VARIABLE"
        ]
    );
}

#[test]
fn enum_is_contextual() {
    assert_eq!(kinds("<?php enum Foo {}"), ["T_ENUM", "T_STRING", "{", "}"]);
    assert_eq!(kinds("<?php enum;"), ["T_STRING", ";"]);
    assert_eq!(kinds("<?php enum extends"), ["T_STRING", "T_EXTENDS"]);
}

#[test]
fn asymmetric_visibility_and_yield_from() {
    assert_eq!(
        kinds("<?php PrIvAtE(SET) public(set) YiElD  FrOm $x yield"),
        [
            "T_PRIVATE_SET",
            "T_PUBLIC_SET",
            "T_YIELD_FROM",
            "T_VARIABLE",
            "T_YIELD"
        ]
    );
}

#[test]
fn qualified_names() {
    assert_eq!(
        kinds("<?php A\\B \\A\\B namespace\\A \\"),
        [
            "T_NAME_QUALIFIED",
            "T_NAME_FULLY_QUALIFIED",
            "T_NAME_RELATIVE",
            "T_NS_SEPARATOR"
        ]
    );
}

#[test]
fn interpolated_string() {
    assert_eq!(
        kinds("<?php \"a $b[1] $c->d {$e} ${f}\""),
        [
            "\"",
            "T_ENCAPSED_AND_WHITESPACE",
            "T_VARIABLE",
            "[",
            "T_NUM_STRING",
            "]",
            "T_ENCAPSED_AND_WHITESPACE",
            "T_VARIABLE",
            "T_OBJECT_OPERATOR",
            "T_STRING",
            "T_ENCAPSED_AND_WHITESPACE",
            "T_CURLY_OPEN",
            "T_VARIABLE",
            "}",
            "T_ENCAPSED_AND_WHITESPACE",
            "T_DOLLAR_OPEN_CURLY_BRACES",
            "T_STRING_VARNAME",
            "}",
            "\""
        ]
    );
    assert_eq!(
        kinds("<?php \"plain\" 'x'"),
        ["T_CONSTANT_ENCAPSED_STRING"; 2]
    );
}

#[test]
fn heredoc_and_nowdoc() {
    assert_eq!(
        kinds("<?php <<<EOT\nhi $x\nEOT;\n"),
        [
            "T_START_HEREDOC",
            "T_ENCAPSED_AND_WHITESPACE",
            "T_VARIABLE",
            "T_ENCAPSED_AND_WHITESPACE",
            "T_END_HEREDOC",
            ";"
        ]
    );
    assert_eq!(
        kinds("<?php <<<'EOT'\nhi $x\n  EOT;"),
        [
            "T_START_HEREDOC",
            "T_ENCAPSED_AND_WHITESPACE",
            "T_END_HEREDOC",
            ";"
        ]
    );
    assert_eq!(
        kinds("<?php <<<EOT\nEOT;"),
        ["T_START_HEREDOC", "T_END_HEREDOC", ";"]
    );
}

#[test]
fn comments() {
    // a `?>` ends a line comment
    assert_eq!(texts("<?php # a ?>b"), ["<?php ", "# a ", "?>", "b"]);
    assert_eq!(
        kinds(
            "<?php /* x */ /** doc */ // y
#[A]"
        ),
        ["T_ATTRIBUTE", "T_STRING", "]"]
    );
    assert_eq!(
        tokenize(b"<?php /** doc */")
            .iter()
            .map(|t| t.kind)
            .collect::<Vec<_>>(),
        [T::OpenTag, T::DocComment]
    );
}

#[test]
fn line_numbers() {
    let toks = tokenize(b"<?php\n$a\n/* x\ny */ $b");
    let lines: Vec<u32> = toks
        .iter()
        .filter(|t| t.kind == T::Variable)
        .map(|t| t.line)
        .collect();
    assert_eq!(lines, [2, 4]);
}

#[test]
fn halt_compiler_data_is_inline_html() {
    assert_eq!(
        kinds("<?php __halt_compiler(); raw <?php data"),
        ["T_HALT_COMPILER", "(", ")", ";", "T_INLINE_HTML"]
    );
}

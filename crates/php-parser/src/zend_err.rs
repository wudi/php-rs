//! Zend-style "syntax error, unexpected ..." messages (`zend_yytnamerr`).

/// Bison token descriptions from zend_language_parser.y (`%token` names).
fn describe(name: &str) -> Option<&'static str> {
    Some(match name {
        "T_LNUMBER" => "integer",
        "T_DNUMBER" => "floating-point number",
        "T_STRING" => "identifier",
        "T_NAME_FULLY_QUALIFIED" => "fully qualified name",
        "T_NAME_RELATIVE" => "namespace-relative name",
        "T_NAME_QUALIFIED" => "namespaced name",
        "T_VARIABLE" => "variable",
        "T_INLINE_HTML" => "T_INLINE_HTML",
        "T_ENCAPSED_AND_WHITESPACE" => "string content",
        "T_CONSTANT_ENCAPSED_STRING" => "quoted string",
        "T_STRING_VARNAME" => "variable name",
        "T_NUM_STRING" => "number",
        "T_COMMENT" => "comment",
        "T_DOC_COMMENT" => "doc comment",
        "T_OPEN_TAG" => "open tag",
        "T_WHITESPACE" => "whitespace",
        "T_START_HEREDOC" => "heredoc start",
        "T_END_HEREDOC" => "heredoc end",
        "T_BAD_CHARACTER" => "invalid character",
        _ => return None,
    })
}

/// Fixed-form tokens: their literal spelling.
fn literal(name: &str) -> Option<&'static str> {
    Some(match name {
        "T_INCLUDE" => "include",
        "T_INCLUDE_ONCE" => "include_once",
        "T_EVAL" => "eval",
        "T_REQUIRE" => "require",
        "T_REQUIRE_ONCE" => "require_once",
        "T_LOGICAL_OR" => "or",
        "T_LOGICAL_XOR" => "xor",
        "T_LOGICAL_AND" => "and",
        "T_PRINT" => "print",
        "T_YIELD" => "yield",
        "T_YIELD_FROM" => "yield from",
        "T_INSTANCEOF" => "instanceof",
        "T_NEW" => "new",
        "T_CLONE" => "clone",
        "T_EXIT" => "exit",
        "T_IF" => "if",
        "T_ELSEIF" => "elseif",
        "T_ELSE" => "else",
        "T_ENDIF" => "endif",
        "T_ECHO" => "echo",
        "T_DO" => "do",
        "T_WHILE" => "while",
        "T_ENDWHILE" => "endwhile",
        "T_FOR" => "for",
        "T_ENDFOR" => "endfor",
        "T_FOREACH" => "foreach",
        "T_ENDFOREACH" => "endforeach",
        "T_DECLARE" => "declare",
        "T_ENDDECLARE" => "enddeclare",
        "T_AS" => "as",
        "T_SWITCH" => "switch",
        "T_ENDSWITCH" => "endswitch",
        "T_CASE" => "case",
        "T_DEFAULT" => "default",
        "T_MATCH" => "match",
        "T_BREAK" => "break",
        "T_CONTINUE" => "continue",
        "T_GOTO" => "goto",
        "T_FUNCTION" => "function",
        "T_FN" => "fn",
        "T_CONST" => "const",
        "T_RETURN" => "return",
        "T_TRY" => "try",
        "T_CATCH" => "catch",
        "T_FINALLY" => "finally",
        "T_THROW" => "throw",
        "T_USE" => "use",
        "T_INSTEADOF" => "insteadof",
        "T_GLOBAL" => "global",
        "T_STATIC" => "static",
        "T_ABSTRACT" => "abstract",
        "T_FINAL" => "final",
        "T_PRIVATE" => "private",
        "T_PROTECTED" => "protected",
        "T_PUBLIC" => "public",
        "T_PRIVATE_SET" => "private(set)",
        "T_PROTECTED_SET" => "protected(set)",
        "T_PUBLIC_SET" => "public(set)",
        "T_READONLY" => "readonly",
        "T_VAR" => "var",
        "T_UNSET" => "unset",
        "T_ISSET" => "isset",
        "T_EMPTY" => "empty",
        "T_HALT_COMPILER" => "__halt_compiler",
        "T_CLASS" => "class",
        "T_TRAIT" => "trait",
        "T_INTERFACE" => "interface",
        "T_ENUM" => "enum",
        "T_EXTENDS" => "extends",
        "T_IMPLEMENTS" => "implements",
        "T_NAMESPACE" => "namespace",
        "T_LIST" => "list",
        "T_ARRAY" => "array",
        "T_CALLABLE" => "callable",
        "T_LINE" => "__LINE__",
        "T_FILE" => "__FILE__",
        "T_DIR" => "__DIR__",
        "T_CLASS_C" => "__CLASS__",
        "T_TRAIT_C" => "__TRAIT__",
        "T_METHOD_C" => "__METHOD__",
        "T_FUNC_C" => "__FUNCTION__",
        "T_PROPERTY_C" => "__PROPERTY__",
        "T_NS_C" => "__NAMESPACE__",
        "T_ATTRIBUTE" => "#[",
        "T_PLUS_EQUAL" => "+=",
        "T_MINUS_EQUAL" => "-=",
        "T_MUL_EQUAL" => "*=",
        "T_DIV_EQUAL" => "/=",
        "T_CONCAT_EQUAL" => ".=",
        "T_MOD_EQUAL" => "%=",
        "T_AND_EQUAL" => "&=",
        "T_OR_EQUAL" => "|=",
        "T_XOR_EQUAL" => "^=",
        "T_SL_EQUAL" => "<<=",
        "T_SR_EQUAL" => ">>=",
        "T_COALESCE_EQUAL" => "??=",
        "T_BOOLEAN_OR" => "||",
        "T_BOOLEAN_AND" => "&&",
        "T_IS_EQUAL" => "==",
        "T_IS_NOT_EQUAL" => "!=",
        "T_IS_IDENTICAL" => "===",
        "T_IS_NOT_IDENTICAL" => "!==",
        "T_IS_SMALLER_OR_EQUAL" => "<=",
        "T_IS_GREATER_OR_EQUAL" => ">=",
        "T_SPACESHIP" => "<=>",
        "T_SL" => "<<",
        "T_SR" => ">>",
        "T_INC" => "++",
        "T_DEC" => "--",
        "T_INT_CAST" => "(int)",
        "T_DOUBLE_CAST" => "(float)",
        "T_STRING_CAST" => "(string)",
        "T_ARRAY_CAST" => "(array)",
        "T_OBJECT_CAST" => "(object)",
        "T_BOOL_CAST" => "(bool)",
        "T_UNSET_CAST" => "(unset)",
        "T_VOID_CAST" => "(void)",
        "T_OBJECT_OPERATOR" => "->",
        "T_NULLSAFE_OBJECT_OPERATOR" => "?->",
        "T_DOUBLE_ARROW" => "=>",
        "T_OPEN_TAG_WITH_ECHO" => "<?=",
        "T_CLOSE_TAG" => "?>",
        "T_DOLLAR_OPEN_CURLY_BRACES" => "${",
        "T_CURLY_OPEN" => "{$",
        "T_PAAMAYIM_NEKUDOTAYIM" => "::",
        "T_NS_SEPARATOR" => "\\",
        "T_ELLIPSIS" => "...",
        "T_COALESCE" => "??",
        "T_POW" => "**",
        "T_POW_EQUAL" => "**=",
        "T_PIPE" => "|>",
        "T_AMPERSAND_FOLLOWED_BY_VAR_OR_VARARG" => "&",
        "T_AMPERSAND_NOT_FOLLOWED_BY_VAR_OR_VARARG" => "&",
        _ => return None,
    })
}

/// Describe the unexpected token like `zend_yytnamerr` (state 0/2).
pub fn unexpected(name: &str, text: &[u8], at_eof: bool) -> String {
    if at_eof {
        return "end of file".into();
    }
    if name == "\"" {
        return "double-quote mark".into();
    }
    if let Some(l) = literal(name) {
        return format!("token \"{l}\"");
    }
    if name.chars().count() == 1 && !name.starts_with('T') {
        return format!("token \"{name}\"");
    }
    let mut toktype = describe(name).unwrap_or(name).to_string();
    let mut content: &[u8] = text;
    if content.len() == 1 && toktype == "invalid character" {
        return format!("character 0x{:02X}", content[0]);
    }
    if let Some(p) = content.iter().position(|&c| c == b'\n') {
        content = &content[..p];
    }
    if !content.is_empty() && toktype == "quoted string" {
        if content[0] == b'"' {
            toktype = "double-quoted string".into();
        } else if content[0] == b'\'' {
            toktype = "single-quoted string".into();
        }
    }
    if !content.is_empty() && (content[0] == b'\'' || content[0] == b'"') {
        content = &content[1..];
    }
    if !content.is_empty()
        && (content[content.len() - 1] == b'\'' || content[content.len() - 1] == b'"')
    {
        content = &content[..content.len() - 1];
    }
    if content.len() > 33 {
        return format!(
            "{toktype} \"{}...\"",
            String::from_utf8_lossy(&content[..30])
        );
    }
    format!("{toktype} \"{}\"", String::from_utf8_lossy(content))
}

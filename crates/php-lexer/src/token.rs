use std::borrow::Cow;

macro_rules! define_tokens {
    ($($variant:ident => $name:literal),* $(,)?) => {
        /// Token kinds, named after the `T_*` constants of the Zend scanner.
        /// Single-character tokens are `Char(byte)`.
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        pub enum TokenKind {
            $($variant,)*
            Char(u8),
        }

        // Keep the fieldless indices in the same order as the named kinds.
        enum NamedTokenIndex {
            $($variant,)*
            Count,
        }

        impl TokenKind {
            pub const NAMED: &'static [Self] = &[$(Self::$variant,)*];
            pub const TABLE_SIZE: usize = NamedTokenIndex::Count as usize + 256;

            /// Dense index for tables keyed by token kind.
            pub fn table_index(self) -> usize {
                match self {
                    $(Self::$variant => NamedTokenIndex::$variant as usize,)*
                    Self::Char(c) => NamedTokenIndex::Count as usize + usize::from(c),
                }
            }

            /// The name PHP's tokenizer reports for this kind (`T_ECHO`, or the
            /// character itself for single-character tokens).
            pub fn name(self) -> Cow<'static, str> {
                match self {
                    $(TokenKind::$variant => Cow::Borrowed($name),)*
                    TokenKind::Char(c) => Cow::Owned((c as char).to_string()),
                }
            }
        }
    };
}

define_tokens! {
    LNumber => "T_LNUMBER",
    DNumber => "T_DNUMBER",
    String => "T_STRING",
    NameFullyQualified => "T_NAME_FULLY_QUALIFIED",
    NameRelative => "T_NAME_RELATIVE",
    NameQualified => "T_NAME_QUALIFIED",
    Variable => "T_VARIABLE",
    InlineHtml => "T_INLINE_HTML",
    EncapsedAndWhitespace => "T_ENCAPSED_AND_WHITESPACE",
    ConstantEncapsedString => "T_CONSTANT_ENCAPSED_STRING",
    StringVarname => "T_STRING_VARNAME",
    NumString => "T_NUM_STRING",
    Include => "T_INCLUDE",
    IncludeOnce => "T_INCLUDE_ONCE",
    Eval => "T_EVAL",
    Require => "T_REQUIRE",
    RequireOnce => "T_REQUIRE_ONCE",
    LogicalOr => "T_LOGICAL_OR",
    LogicalXor => "T_LOGICAL_XOR",
    LogicalAnd => "T_LOGICAL_AND",
    Print => "T_PRINT",
    Yield => "T_YIELD",
    YieldFrom => "T_YIELD_FROM",
    Instanceof => "T_INSTANCEOF",
    New => "T_NEW",
    Clone => "T_CLONE",
    Exit => "T_EXIT",
    If => "T_IF",
    Elseif => "T_ELSEIF",
    Else => "T_ELSE",
    Endif => "T_ENDIF",
    Echo => "T_ECHO",
    Do => "T_DO",
    While => "T_WHILE",
    Endwhile => "T_ENDWHILE",
    For => "T_FOR",
    Endfor => "T_ENDFOR",
    Foreach => "T_FOREACH",
    Endforeach => "T_ENDFOREACH",
    Declare => "T_DECLARE",
    Enddeclare => "T_ENDDECLARE",
    As => "T_AS",
    Switch => "T_SWITCH",
    Endswitch => "T_ENDSWITCH",
    Case => "T_CASE",
    Default => "T_DEFAULT",
    Match => "T_MATCH",
    Break => "T_BREAK",
    Continue => "T_CONTINUE",
    Goto => "T_GOTO",
    Function => "T_FUNCTION",
    Fn => "T_FN",
    Const => "T_CONST",
    Return => "T_RETURN",
    Try => "T_TRY",
    Catch => "T_CATCH",
    Finally => "T_FINALLY",
    Throw => "T_THROW",
    Use => "T_USE",
    Insteadof => "T_INSTEADOF",
    Global => "T_GLOBAL",
    Static => "T_STATIC",
    Abstract => "T_ABSTRACT",
    Final => "T_FINAL",
    Private => "T_PRIVATE",
    Protected => "T_PROTECTED",
    Public => "T_PUBLIC",
    PrivateSet => "T_PRIVATE_SET",
    ProtectedSet => "T_PROTECTED_SET",
    PublicSet => "T_PUBLIC_SET",
    Readonly => "T_READONLY",
    Var => "T_VAR",
    Unset => "T_UNSET",
    Isset => "T_ISSET",
    Empty => "T_EMPTY",
    HaltCompiler => "T_HALT_COMPILER",
    Class => "T_CLASS",
    Trait => "T_TRAIT",
    Interface => "T_INTERFACE",
    Enum => "T_ENUM",
    Extends => "T_EXTENDS",
    Implements => "T_IMPLEMENTS",
    Namespace => "T_NAMESPACE",
    List => "T_LIST",
    Array => "T_ARRAY",
    Callable => "T_CALLABLE",
    Line => "T_LINE",
    File => "T_FILE",
    Dir => "T_DIR",
    ClassC => "T_CLASS_C",
    TraitC => "T_TRAIT_C",
    MethodC => "T_METHOD_C",
    FuncC => "T_FUNC_C",
    PropertyC => "T_PROPERTY_C",
    NsC => "T_NS_C",
    Attribute => "T_ATTRIBUTE",
    PlusEqual => "T_PLUS_EQUAL",
    MinusEqual => "T_MINUS_EQUAL",
    MulEqual => "T_MUL_EQUAL",
    DivEqual => "T_DIV_EQUAL",
    ConcatEqual => "T_CONCAT_EQUAL",
    ModEqual => "T_MOD_EQUAL",
    AndEqual => "T_AND_EQUAL",
    OrEqual => "T_OR_EQUAL",
    XorEqual => "T_XOR_EQUAL",
    SlEqual => "T_SL_EQUAL",
    SrEqual => "T_SR_EQUAL",
    CoalesceEqual => "T_COALESCE_EQUAL",
    BooleanOr => "T_BOOLEAN_OR",
    BooleanAnd => "T_BOOLEAN_AND",
    IsEqual => "T_IS_EQUAL",
    IsNotEqual => "T_IS_NOT_EQUAL",
    IsIdentical => "T_IS_IDENTICAL",
    IsNotIdentical => "T_IS_NOT_IDENTICAL",
    IsSmallerOrEqual => "T_IS_SMALLER_OR_EQUAL",
    IsGreaterOrEqual => "T_IS_GREATER_OR_EQUAL",
    Spaceship => "T_SPACESHIP",
    Sl => "T_SL",
    Sr => "T_SR",
    Inc => "T_INC",
    Dec => "T_DEC",
    IntCast => "T_INT_CAST",
    DoubleCast => "T_DOUBLE_CAST",
    StringCast => "T_STRING_CAST",
    ArrayCast => "T_ARRAY_CAST",
    ObjectCast => "T_OBJECT_CAST",
    BoolCast => "T_BOOL_CAST",
    UnsetCast => "T_UNSET_CAST",
    VoidCast => "T_VOID_CAST",
    ObjectOperator => "T_OBJECT_OPERATOR",
    NullsafeObjectOperator => "T_NULLSAFE_OBJECT_OPERATOR",
    DoubleArrow => "T_DOUBLE_ARROW",
    Comment => "T_COMMENT",
    DocComment => "T_DOC_COMMENT",
    OpenTag => "T_OPEN_TAG",
    OpenTagWithEcho => "T_OPEN_TAG_WITH_ECHO",
    CloseTag => "T_CLOSE_TAG",
    Whitespace => "T_WHITESPACE",
    StartHeredoc => "T_START_HEREDOC",
    EndHeredoc => "T_END_HEREDOC",
    DollarOpenCurlyBraces => "T_DOLLAR_OPEN_CURLY_BRACES",
    CurlyOpen => "T_CURLY_OPEN",
    PaamayimNekudotayim => "T_DOUBLE_COLON",
    NsSeparator => "T_NS_SEPARATOR",
    Ellipsis => "T_ELLIPSIS",
    Coalesce => "T_COALESCE",
    Pow => "T_POW",
    PowEqual => "T_POW_EQUAL",
    AmpersandFollowedByVarOrVararg => "T_AMPERSAND_FOLLOWED_BY_VAR_OR_VARARG",
    AmpersandNotFollowedByVarOrVararg => "T_AMPERSAND_NOT_FOLLOWED_BY_VAR_OR_VARARG",
    BadCharacter => "T_BAD_CHARACTER",
    Pipe => "T_PIPE",
}

/// A token as a byte span of the source plus the line it starts on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Token {
    pub kind: TokenKind,
    pub start: usize,
    pub end: usize,
    pub line: u32,
}

impl Token {
    pub fn text<'a>(&self, src: &'a [u8]) -> &'a [u8] {
        &src[self.start..self.end]
    }

    /// Whitespace and comments, which the parser skips.
    pub fn is_trivia(&self) -> bool {
        matches!(
            self.kind,
            TokenKind::Whitespace | TokenKind::Comment | TokenKind::DocComment
        )
    }
}

//! Idiomatic error types. [`RegexError`] groups the roughly 100 C-style `i32`
//! error codes into semantic variants, and keeps each original code for interop.

use std::fmt;

use crate::oniguruma::*;
use crate::regerror::{onig_error_code_to_str, onig_error_code_to_str_without_param};

/// Error type for regex compilation and matching operations.
///
/// The enum is `#[non_exhaustive]`: a `match` outside this crate needs a
/// wildcard arm, because new variants may be added.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RegexError {
    /// Memory allocation failure.
    Memory,
    /// Match-stack limit exceeded.
    MatchStackLimitOver,
    /// Retry limit in match exceeded.
    RetryLimitInMatchOver,
    /// Retry limit in search exceeded.
    RetryLimitInSearchOver,
    /// Subexpression call limit exceeded.
    SubexpCallLimitOver,
    /// Time limit exceeded.
    TimeLimitOver,
    /// Parse depth limit exceeded.
    ParseDepthLimitOver,
    /// Syntax error in the pattern.
    Syntax {
        /// The C error code, from `-100` to `-999` (for example
        /// `ONIGERR_INVALID_CHAR_PROPERTY_NAME`).
        code: i32,
        /// The message C Oniguruma gives for `code`. A group or property name
        /// that the parser recorded fills the placeholder, as in
        /// `invalid character property name {Nope}`; the placeholder is dropped
        /// when there is no name.
        message: String,
    },
    /// Invalid argument passed to a function.
    InvalidArgument,
    /// Internal engine bug (should not occur in correct usage).
    InternalBug {
        /// The C error code, one of the `ONIGERR_*` internal-bug codes (for
        /// example `ONIGERR_PARSER_BUG`).
        code: i32,
        /// The message C Oniguruma gives for `code`, such as
        /// `internal parser error (bug)`.
        message: String,
    },
    /// Library not initialized.
    NotInitialized,
    /// Invalid encoding or encoding combination.
    Encoding {
        /// The C error code, such as `ONIGERR_DEFAULT_ENCODING_IS_NOT_SET` or
        /// `ONIGERR_NOT_SUPPORTED_ENCODING_COMBINATION`.
        code: i32,
        /// The message C Oniguruma gives for `code`, such as
        /// `default multibyte-encoding is not set`.
        message: String,
    },
    /// Other error not covered by specific variants.
    Other(i32),
}

impl fmt::Display for RegexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegexError::Memory => write!(f, "memory allocation failed"),
            RegexError::MatchStackLimitOver => write!(f, "match-stack limit over"),
            RegexError::RetryLimitInMatchOver => write!(f, "retry-limit-in-match over"),
            RegexError::RetryLimitInSearchOver => write!(f, "retry-limit-in-search over"),
            RegexError::SubexpCallLimitOver => write!(f, "subexp-call-limit-in-search over"),
            RegexError::TimeLimitOver => write!(f, "time limit over"),
            RegexError::ParseDepthLimitOver => write!(f, "parse depth limit over"),
            RegexError::Syntax { message, .. } => write!(f, "syntax error: {}", message),
            RegexError::InvalidArgument => write!(f, "invalid argument"),
            RegexError::InternalBug { message, .. } => write!(f, "internal error: {}", message),
            RegexError::NotInitialized => write!(f, "library is not initialized"),
            RegexError::Encoding { message, .. } => write!(f, "encoding error: {}", message),
            RegexError::Other(code) => write!(f, "error code {}", code),
        }
    }
}

impl std::error::Error for RegexError {}

impl From<i32> for RegexError {
    /// Builds the error from a bare code. A message that would name a group
    /// or property drops the name placeholder, as there is no name to show.
    fn from(code: i32) -> Self {
        RegexError::with_message(code, onig_error_code_to_str_without_param)
    }
}

impl RegexError {
    /// Builds the error `onig_new` reports. With the name the parser recorded
    /// (C's `einfo->par`), the message is the one C's
    /// `onig_error_code_to_str(s, code, einfo)` prints. Without one, where C
    /// would print an empty `<>`, the placeholder is dropped as in
    /// `RegexError::from(code)`.
    pub(crate) fn from_error_name(code: i32, name: Option<&[u8]>) -> Self {
        match name {
            Some(name) => RegexError::with_message(code, |c| onig_error_code_to_str(c, Some(name))),
            None => RegexError::from(code),
        }
    }

    fn with_message(code: i32, message: impl FnOnce(i32) -> String) -> Self {
        match code {
            ONIGERR_MEMORY => RegexError::Memory,
            ONIGERR_MATCH_STACK_LIMIT_OVER => RegexError::MatchStackLimitOver,
            ONIGERR_RETRY_LIMIT_IN_MATCH_OVER => RegexError::RetryLimitInMatchOver,
            ONIGERR_RETRY_LIMIT_IN_SEARCH_OVER => RegexError::RetryLimitInSearchOver,
            ONIGERR_SUBEXP_CALL_LIMIT_IN_SEARCH_OVER => RegexError::SubexpCallLimitOver,
            ONIGERR_TIME_LIMIT_OVER => RegexError::TimeLimitOver,
            ONIGERR_PARSE_DEPTH_LIMIT_OVER => RegexError::ParseDepthLimitOver,
            ONIGERR_INVALID_ARGUMENT => RegexError::InvalidArgument,
            ONIGERR_LIBRARY_IS_NOT_INITIALIZED => RegexError::NotInitialized,

            // Internal bugs
            ONIGERR_TYPE_BUG
            | ONIGERR_PARSER_BUG
            | ONIGERR_STACK_BUG
            | ONIGERR_UNDEFINED_BYTECODE
            | ONIGERR_UNEXPECTED_BYTECODE => RegexError::InternalBug {
                code,
                message: message(code),
            },

            // Encoding errors
            ONIGERR_DEFAULT_ENCODING_IS_NOT_SET
            | ONIGERR_SPECIFIED_ENCODING_CANT_CONVERT_TO_WIDE_CHAR
            | ONIGERR_NOT_SUPPORTED_ENCODING_COMBINATION => RegexError::Encoding {
                code,
                message: message(code),
            },

            // Syntax / pattern errors (range -100..-999)
            c if onig_is_pattern_error(c) => RegexError::Syntax {
                code: c,
                message: message(c),
            },

            _ => RegexError::Other(code),
        }
    }
}

impl RegexError {
    /// Returns the original C error code, if applicable.
    pub fn code(&self) -> i32 {
        match self {
            RegexError::Memory => ONIGERR_MEMORY,
            RegexError::MatchStackLimitOver => ONIGERR_MATCH_STACK_LIMIT_OVER,
            RegexError::RetryLimitInMatchOver => ONIGERR_RETRY_LIMIT_IN_MATCH_OVER,
            RegexError::RetryLimitInSearchOver => ONIGERR_RETRY_LIMIT_IN_SEARCH_OVER,
            RegexError::SubexpCallLimitOver => ONIGERR_SUBEXP_CALL_LIMIT_IN_SEARCH_OVER,
            RegexError::TimeLimitOver => ONIGERR_TIME_LIMIT_OVER,
            RegexError::ParseDepthLimitOver => ONIGERR_PARSE_DEPTH_LIMIT_OVER,
            RegexError::InvalidArgument => ONIGERR_INVALID_ARGUMENT,
            RegexError::NotInitialized => ONIGERR_LIBRARY_IS_NOT_INITIALIZED,
            RegexError::Syntax { code, .. } => *code,
            RegexError::InternalBug { code, .. } => *code,
            RegexError::Encoding { code, .. } => *code,
            RegexError::Other(code) => *code,
        }
    }
}

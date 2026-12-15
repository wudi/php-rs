//! The parser supplies the complete PHP error message.

pub use message as zend_message;

pub fn message(e: &php_parser::ParseError, _src: &[u8]) -> String {
    e.message.clone()
}

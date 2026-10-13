//! Parse error message text (the parser already formats Zend-style).

pub fn zend_message(e: &php_parser::ParseError, _src: &[u8]) -> String {
    e.message.clone()
}

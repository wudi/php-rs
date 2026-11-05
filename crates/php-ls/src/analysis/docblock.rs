//! Minimal docblock scanning. Only the tags the server uses are parsed, and
//! malformed input is ignored rather than reported.

#[derive(Clone, Debug, Default)]
pub struct DocBlock {
    pub params: Vec<DocParam>,
    pub return_type: Option<String>,
    pub var: Option<String>,
}

#[derive(Clone, Debug)]
pub struct DocParam {
    pub type_text: String,
    /// without the `$`
    pub name: String,
    pub description: String,
}

pub fn parse(doc: &str) -> DocBlock {
    let mut block = DocBlock::default();
    for line in doc.lines() {
        let line = line.trim().trim_start_matches('*').trim();
        let Some(rest) = line.strip_prefix('@') else {
            continue;
        };
        let (tag, rest) = match rest.find(char::is_whitespace) {
            Some(i) => (&rest[..i], rest[i..].trim()),
            None => (rest, ""),
        };
        match tag {
            "param" => {
                if let Some(param) = parse_param(rest) {
                    block.params.push(param);
                }
            }
            "return" => block.return_type = Some(take_type(rest).0),
            "var" => block.var = Some(take_type(rest).0),
            _ => {}
        }
    }
    block
}

fn parse_param(rest: &str) -> Option<DocParam> {
    let words: Vec<&str> = rest.split_whitespace().collect();
    let dollar = words.iter().position(|word| {
        word.trim_start_matches('&')
            .trim_start_matches("...")
            .starts_with('$')
    })?;
    let name = words[dollar]
        .trim_start_matches('&')
        .trim_start_matches("...")
        .trim_start_matches('$');
    if name.is_empty() {
        return None;
    }
    Some(DocParam {
        type_text: words[..dollar].join(" "),
        name: name.to_owned(),
        description: words[dollar + 1..].join(" "),
    })
}

/// Consumes the leading type expression, which may contain spaces inside
/// generics or callable signatures.
fn take_type(rest: &str) -> (String, usize) {
    let mut depth = 0i32;
    let mut end = rest.len();
    for (i, byte) in rest.bytes().enumerate() {
        match byte {
            b'<' | b'(' | b'{' | b'[' => depth += 1,
            b'>' | b')' | b'}' | b']' => depth -= 1,
            b' ' | b'\t' if depth <= 0 => {
                end = i;
                break;
            }
            _ => {}
        }
    }
    (rest[..end].trim().to_owned(), end)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let block = parse("@throws RuntimeException nope");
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

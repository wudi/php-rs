//! Build the Zend-derived yacc grammar with lrpar. The grammar is kept in
//! `YaccKind::Original(GenericParseTree)` mode — actions stripped, exactly as
//! produced from `Zend/zend_language_parser.y` by `scripts/strip_zend_grammar.py`
//! — and emits:
//!   * the generated parser module,
//!   * a `token_map.rs` mapping terminal names to lrpar token ids,
//!   * a `rule_map.rs` mapping rule names to lrpar rule ids.
//! AST construction walks the generic parse tree in `src/tree.rs`.

use cfgrammar::yacc::{YaccKind, YaccOriginalActionKind};
use lrpar::{CTParserBuilder, RecoveryKind};

fn rust_string_literal(k: &str) -> String {
    let mut out = String::from("\"");
    for c in k.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                out.push_str(&format!("\\u{{{:x}}}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push('\"');
    out
}

fn main() {
    let out_dir = std::env::var("OUT_DIR").unwrap();
    let ctp = CTParserBuilder::<lrlex::DefaultLexerTypes<u32>>::new()
        .yacckind(YaccKind::Original(YaccOriginalActionKind::GenericParseTree))
        // Only the first error is reported (Zend stops at the first syntax
        // error too) and CPCT+ can allocate hundreds of MB on a short
        // "a b c"-style error, so recovery is pointless work.
        .recoverer(RecoveryKind::None)
        .grammar_in_src_dir("zend.y")
        .unwrap()
        .build()
        .unwrap();

    let mut s = String::from("pub static TOKENS: &[(&str, u32)] = &[\n");
    let mut entries: Vec<_> = ctp
        .token_map()
        .iter()
        .map(|(k, v)| (k.clone(), *v))
        .collect();
    entries.sort();
    for (k, v) in entries {
        s.push_str("    (");
        s.push_str(&rust_string_literal(&k));
        s.push_str(&format!(", {v}),\n"));
    }
    s.push_str("];\n");
    std::fs::write(format!("{out_dir}/token_map.rs"), s).unwrap();

    // rule names indexed by ridx (0 is the implicit start rule wrapper)
    let g = ctp.yacc_grammar();
    let mut names: Vec<String> = Vec::with_capacity(usize::from(g.rules_len()));
    for ridx in g.iter_rules() {
        names.push(g.rule_name_str(ridx).to_string());
    }
    let mut s = String::from("pub static RULE_NAMES: &[&str] = &[\n");
    for n in names {
        s.push_str("    ");
        s.push_str(&rust_string_literal(&n));
        s.push_str(",\n");
    }
    s.push_str("];\n");
    std::fs::write(format!("{out_dir}/rule_map.rs"), s).unwrap();
}

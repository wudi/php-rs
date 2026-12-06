//! Build the Zend-derived yacc grammar with lrpar. The grammar is kept in
//! `YaccKind::Original(GenericParseTree)` mode — actions stripped, exactly as
//! produced from `Zend/zend_language_parser.y` by `scripts/strip_zend_grammar.py`
//! — and emits:
//!   * the generated parser module,
//!   * a `token_map.rs` mapping terminal names to lrpar token ids,
//!   * a `rule_map.rs` mapping rule names to lrpar rule ids,
//!   * `err_table.rs`, the parse table in bison's shape so a syntax error can
//!     report the same `, expecting ...` clause Zend does.

use cfgrammar::yacc::{YaccGrammar, YaccKind, YaccOriginalActionKind};
use lrpar::{CTParserBuilder, RecoveryKind};
use lrtable::{Action, Minimiser, from_yacc};

/// Action encodings in `err_table.rs`.
const ACT_ERROR: u32 = 0;
const ACT_ACCEPT: u32 = 0x4000_0000;
const ACT_REDUCE: u32 = 0x8000_0000;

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

/// Bison ranks terminals by `%token`/precedence declaration order, which decides
/// the order of the `, expecting A or B or C` list. lrpar numbers `%token`
/// symbols the same way, but ranks punctuation last; these are the punctuation
/// ranks php-src's bison assigns (the precedence-declared ones first, then the
/// literals that only appear in rules).
const PREC_PUNCT: &[&str] = &[
    "=", "?", ":", "|", "^", "<", ">", ".", "+", "-", "*", "/", "%", "!", "~", "@",
];
const TRAILING_PUNCT: &[&str] = &[",", "]", ";", "(", ")", "{", "}", "[", "`", "\\\"", "$"];

/// Emit the parse table plus each terminal's bison rank.
///
/// Bison's error message is a local computation over its state table
/// (`yypcontext_expected_tokens`): a terminal counts as expected when its table
/// entry exists and is neither an error nor the state's default reduction, and
/// at most four are printed. Its tables are built from the same conflict-free
/// LALR(1) automaton lrpar builds, so the sets agree once the default
/// reductions are reconstructed the same way — which the emitted table does.
fn emit_err_table(grm: &YaccGrammar<u32>, out_dir: &str) {
    let (sg, st) = from_yacc(grm, Minimiser::Pager).unwrap();
    let nstates = usize::from(sg.all_states_len());
    let ntokens = usize::from(grm.tokens_len());

    let mut default = vec![0u16; nstates];
    let mut aoff = vec![0u32; nstates];
    let mut alen = vec![0u16; nstates];
    let mut acts: Vec<(u8, u32)> = Vec::new();

    for s in sg.iter_stidxs() {
        let si = usize::from(s);
        // Bison's yydefact: the reduction the state takes without a lookahead,
        // i.e. the most frequent reduce action over the whole row.
        let mut counts: Vec<(u16, u16)> = Vec::new();
        for t in st.state_actions(s) {
            if let Action::Reduce(p) = st.action(s, t) {
                let p = usize::from(p) as u16;
                match counts.iter_mut().find(|(q, _)| *q == p) {
                    Some((_, c)) => *c += 1,
                    None => counts.push((p, 1)),
                }
            }
        }
        default[si] = counts
            .iter()
            .max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(&a.0)))
            .map_or(0, |&(p, _)| p + 1);

        aoff[si] = acts.len() as u32;
        let mut entries: Vec<(u8, u32)> = Vec::new();
        for t in st.state_actions(s) {
            let code = match st.action(s, t) {
                // the default reduction is implicit: bison leaves it out of the
                // table, which is exactly what makes the expected list skip it
                Action::Reduce(p) if default[si] == usize::from(p) as u16 + 1 => continue,
                Action::Reduce(p) => ACT_REDUCE | (usize::from(p) as u32 + 1),
                Action::Shift(ns) => 1 + u32::from(ns),
                Action::Accept => ACT_ACCEPT,
                Action::Error => ACT_ERROR,
            };
            entries.push((usize::from(t) as u8, code));
        }
        entries.sort_unstable_by_key(|&(t, _)| t);
        alen[si] = entries.len() as u16;
        acts.extend(entries);
    }

    let mut goff = vec![0u32; nstates];
    let mut glen = vec![0u16; nstates];
    let mut gotos: Vec<(u8, u16)> = Vec::new();
    for s in sg.iter_stidxs() {
        let si = usize::from(s);
        goff[si] = gotos.len() as u32;
        let mut row: Vec<(u8, u16)> = Vec::new();
        for ridx in grm.iter_rules() {
            if let Some(ns) = st.goto(s, ridx) {
                row.push((usize::from(ridx) as u8, usize::from(ns) as u16));
            }
        }
        glen[si] = row.len() as u16;
        gotos.extend(row);
    }

    let mut rank = vec![0u16; ntokens];
    for (name, t) in grm.tokens_map() {
        let i = usize::from(t);
        rank[i] = if let Some(p) = PREC_PUNCT.iter().position(|&x| x == name) {
            p as u16
        } else if let Some(p) = TRAILING_PUNCT.iter().position(|&x| x == name) {
            1000 + p as u16
        } else {
            100 + usize::from(t) as u16
        };
    }

    let mut s = String::new();
    let arr = |s: &mut String, name: &str, ty: &str, vals: &[String]| {
        s.push_str(&format!("pub static {name}: &[{ty}] = &[\n"));
        for chunk in vals.chunks(16) {
            s.push_str("    ");
            s.push_str(&chunk.join(", "));
            s.push_str(",\n");
        }
        s.push_str("];\n");
    };
    arr(
        &mut s,
        "ERR_DEFAULT_RULE",
        "u16",
        &default.iter().map(|v| v.to_string()).collect::<Vec<_>>(),
    );
    arr(
        &mut s,
        "ERR_ACTION_OFF",
        "u32",
        &aoff.iter().map(|v| v.to_string()).collect::<Vec<_>>(),
    );
    arr(
        &mut s,
        "ERR_ACTION_LEN",
        "u16",
        &alen.iter().map(|v| v.to_string()).collect::<Vec<_>>(),
    );
    arr(
        &mut s,
        "ERR_GOTO_OFF",
        "u32",
        &goff.iter().map(|v| v.to_string()).collect::<Vec<_>>(),
    );
    arr(
        &mut s,
        "ERR_GOTO_LEN",
        "u16",
        &glen.iter().map(|v| v.to_string()).collect::<Vec<_>>(),
    );
    arr(
        &mut s,
        "ERR_RANK",
        "u16",
        &rank.iter().map(|v| v.to_string()).collect::<Vec<_>>(),
    );
    s.push_str("pub static ERR_ACTIONS: &[(u8, u32)] = &[\n");
    for chunk in acts.chunks(8) {
        s.push_str("    ");
        s.push_str(
            &chunk
                .iter()
                .map(|(t, c)| format!("({t}, {c})"))
                .collect::<Vec<_>>()
                .join(", "),
        );
        s.push_str(",\n");
    }
    s.push_str("];\n");
    s.push_str("pub static ERR_GOTOS: &[(u8, u16)] = &[\n");
    for chunk in gotos.chunks(8) {
        s.push_str("    ");
        s.push_str(
            &chunk
                .iter()
                .map(|(r, g)| format!("({r}, {g})"))
                .collect::<Vec<_>>()
                .join(", "),
        );
        s.push_str(",\n");
    }
    s.push_str("];\n");

    // reduce actions name a production; map it to its length and its rule (LHS)
    let nprods = usize::from(grm.prods_len());
    let prod_len: Vec<String> = (0..nprods)
        .map(|i| usize::from(grm.prod_len(cfgrammar::PIdx(i as u32))).to_string())
        .collect();
    let prod_rule: Vec<String> = (0..nprods)
        .map(|i| usize::from(grm.prod_to_rule(cfgrammar::PIdx(i as u32))).to_string())
        .collect();
    arr(&mut s, "ERR_PROD_LEN", "u8", &prod_len);
    arr(&mut s, "ERR_PROD_RULE", "u8", &prod_rule);

    s.push_str(&format!(
        "pub const ERR_NSTATES: usize = {nstates};\npub const ERR_NTOKENS: usize = {ntokens};\npub const ERR_EOF: u32 = {};\n",
        usize::from(grm.eof_token_idx())
    ));
    std::fs::write(format!("{out_dir}/err_table.rs"), s).unwrap();
}

/// The editor can parse the PHP 7 brace-offset productions alongside modern
/// syntax. Keep the Zend grammar and its error tables intact for the runtime.
fn build_legacy_offset_grammar(modern: &lrpar::CTParser<u32>, out_dir: &str) {
    println!("cargo:rerun-if-changed=src/zend.y");
    let mut grammar = std::fs::read_to_string("src/zend.y").unwrap();
    for (rule, production) in [
        (
            "callable_variable:\n   simple_variable",
            "variable '{' expr '}'\n  | '(' expr ')' '{' expr '}'\n  | dereferenceable_scalar '{' expr '}'",
        ),
        (
            "new_variable:\n   simple_variable",
            "new_variable '{' expr '}'",
        ),
    ] {
        assert_eq!(grammar.matches(rule).count(), 1, "cannot extend {rule}");
        grammar = grammar.replacen(rule, &format!("{rule}\n  | {production}"), 1);
    }
    // At the seven brace lookaheads the editor prefers shifting an offset
    // over reducing its receiver to a complete expression.
    grammar.insert_str(0, "%expect 7\n");
    let path = format!("{out_dir}/zend_legacy.y");
    std::fs::write(&path, grammar).unwrap();
    let parser = CTParserBuilder::<lrlex::DefaultLexerTypes<u32>>::new()
        .yacckind(YaccKind::Original(YaccOriginalActionKind::GenericParseTree))
        .recoverer(RecoveryKind::None)
        .grammar_path(&path)
        .output_path(format!("{path}.rs"))
        .mod_name("zend_legacy_y")
        .build()
        .unwrap();
    // Both parsers consume the same lexemes and share the AST builder.
    assert_eq!(parser.token_map(), modern.token_map());
    let legacy = parser.yacc_grammar();
    let modern = modern.yacc_grammar();
    for rule in modern.iter_rules() {
        assert_eq!(legacy.rule_name_str(rule), modern.rule_name_str(rule));
    }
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

    emit_err_table(ctp.yacc_grammar(), &out_dir);
    build_legacy_offset_grammar(&ctp, &out_dir);
}

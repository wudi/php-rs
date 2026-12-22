//! Build LR tables from the action-free PHP grammar in `src/grammar.y`. Emit:
//!   * exact runtime tables for the standard grammar and PHP 7 brace offsets,
//!   * the terminal and rule IDs shared by the lexer adapter and tree walker,
//!   * `err_table.rs`, the parse table in bison's shape so a syntax error can
//!     report the same `, expecting ...` clause PHP does.

use std::collections::HashMap;
use std::fmt::Write;
use std::path::Path;

use cfgrammar::yacc::ast::ASTWithValidityInfo;
use cfgrammar::yacc::{YaccGrammar, YaccKind, YaccOriginalActionKind};
use lrtable::{Action, Minimiser, StIdx, StateGraph, StateTable, from_yacc};

/// Action encodings in `err_table.rs`.
const ACT_ERROR: u32 = 0;
const ACT_ACCEPT: u32 = 0x4000_0000;
const ACT_REDUCE: u32 = 0x8000_0000;

const BLOCK_WIDTH: usize = 16;
// High-byte payloads below this encode ordinary production lengths.
// Higher ones select the inner rule of two consecutive unit reductions.
const UNIT_PAIR: u8 = 32;
const RUNTIME_REDUCE: u16 = 1 << 15;
const RUNTIME_ACCEPT: u16 = u16::MAX;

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
fn emit_err_table(
    grm: &YaccGrammar<u32>,
    sg: &StateGraph<u32>,
    st: &StateTable<u32>,
    out_dir: &Path,
) {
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
    std::fs::write(out_dir.join("err_table.rs"), s).unwrap();
}

fn write_words(out_dir: &Path, name: &str, words: Vec<u16>) {
    let bytes: Vec<_> = words.into_iter().flat_map(u16::to_le_bytes).collect();
    std::fs::write(out_dir.join(format!("{name}.bin")), bytes).unwrap();
}

/// Intern fixed-width blocks while retaining the exact action at each cell.
fn emit_packed_rows(
    output: &mut String,
    name: &str,
    columns: usize,
    sg: &StateGraph<u32>,
    out_dir: &Path,
    cell: impl Fn(StIdx<u32>, usize) -> u16,
) {
    let blocks_per_row = columns.div_ceil(BLOCK_WIDTH);
    let mut indices = Vec::new();
    let mut blocks = Vec::new();
    let mut unique = HashMap::new();
    // Reductions keep the same lookahead. Store each terminal block's
    // state indices together and pre-scale the offsets into the word array.
    for block in 0..blocks_per_row {
        for state in sg.iter_stidxs() {
            let values = std::array::from_fn::<_, BLOCK_WIDTH, _>(|i| {
                let col = block * BLOCK_WIDTH + i;
                if col < columns { cell(state, col) } else { 0 }
            });
            let offset = *unique.entry(values).or_insert_with(|| {
                let offset =
                    u16::try_from(blocks.len()).expect("action block offset exceeds 16 bits");
                blocks.extend(values);
                offset
            });
            indices.push(offset);
        }
    }
    let states = usize::from(sg.all_states_len());
    for (suffix, words) in [("indices", indices), ("blocks", blocks)] {
        write_words(out_dir, &format!("{name}_{suffix}"), words);
    }
    writeln!(
        output,
        "PackedRows {{
            states: {states},
            indices: include_bytes!(\"{name}_indices.bin\"),
            blocks: include_bytes!(\"{name}_blocks.bin\"),
        }},",
    )
    .unwrap();
}

/// Only defined gotos can be reached after a reduction. Overlay sparse rows
/// at offsets where all their defined destinations agree, largest rows first.
fn emit_gotos(
    output: &mut String,
    name: &str,
    grm: &YaccGrammar<u32>,
    sg: &StateGraph<u32>,
    st: &StateTable<u32>,
    out_dir: &Path,
) {
    let mut rows: Vec<_> = sg
        .iter_stidxs()
        .map(|state| {
            let entries: Vec<_> = grm
                .iter_rules()
                .filter_map(|rule| {
                    let next = st.goto(state, rule)?;
                    Some((
                        usize::from(rule),
                        u16::try_from(usize::from(next)).unwrap() + 1,
                    ))
                })
                .collect();
            (usize::from(state), entries)
        })
        .collect();
    rows.sort_by_key(|(_, row)| std::cmp::Reverse(row.len()));
    let mut offsets = vec![0u16; rows.len()];
    let mut slots = Vec::new();
    for (state, row) in &rows {
        let Some(&(last, _)) = row.last() else {
            continue;
        };
        let mut base = 0;
        while row
            .iter()
            .any(|&(rule, next)| slots.get(base + rule).is_some_and(|&v| v != 0 && v != next))
        {
            base += 1;
        }
        offsets[*state] = u16::try_from(base).expect("goto row offset exceeds 16 bits");
        slots.resize(slots.len().max(base + last + 1), 0);
        for &(rule, next) in row {
            slots[base + rule] = next;
        }
    }
    // Check every defined transition after all overlapping writes.
    for (state, row) in rows {
        let base = usize::from(offsets[state]);
        for (rule, next) in row {
            assert_eq!(slots[base + rule], next);
        }
    }
    for (suffix, words) in [("offsets", offsets), ("gotos", slots)] {
        write_words(out_dir, &format!("{name}_{suffix}"), words);
    }
    writeln!(
        output,
        r#"
        offsets: include_bytes!("{name}_offsets.bin"),
        gotos: include_bytes!("{name}_gotos.bin"),"#
    )
    .unwrap();
}

fn emit_runtime_table(
    output: &mut String,
    name: &str,
    grm: &YaccGrammar<u32>,
    sg: &StateGraph<u32>,
    st: &StateTable<u32>,
    out_dir: &Path,
) {
    assert!(usize::from(sg.all_states_len()) < usize::from(RUNTIME_REDUCE));
    // A reduction needs only its arity and left-hand rule. Keep them in
    // the action word so the driver need not look up the production.
    let reductions: Vec<_> = grm
        .iter_pidxs()
        .map(|prod| {
            let len = u16::try_from(usize::from(grm.prod_len(prod))).unwrap();
            let rule = u8::try_from(usize::from(grm.prod_to_rule(prod))).unwrap();
            assert!(len < u16::from(UNIT_PAIR));
            RUNTIME_REDUCE | (len << 8) | u16::from(rule)
        })
        .collect();
    writeln!(
        output,
        "pub(super) static {name}: Grammar = Grammar {{
            start: {},
            eof: {},
            actions:",
        usize::from(st.start_state()),
        u32::from(grm.eof_token_idx()),
    )
    .unwrap();
    // If every goto for a rule leads to the same state, we can inspect
    // that state's action at build time. Two unit reductions preserve the
    // same stack base and lookahead, so only the outer goto is needed.
    let mut inner_rules = Vec::new();
    let mut unique_gotos = vec![None; usize::from(grm.rules_len())];
    for rule in grm.iter_rules() {
        let mut gotos = sg.iter_stidxs().filter_map(|s| st.goto(s, rule));
        let Some(first) = gotos.next() else { continue };
        if gotos.any(|s| s != first) {
            continue;
        }
        // Reserve the top tag for ACCEPT. Remaining rules can always use
        // ordinary reductions if the grammar exhausts the available tags.
        let tag = usize::from(UNIT_PAIR) + inner_rules.len();
        if tag >= 127 {
            break;
        }
        inner_rules.push(u8::try_from(usize::from(rule)).unwrap());
        unique_gotos[usize::from(rule)] = Some((first, (tag as u16) << 8));
    }
    emit_packed_rows(
        output,
        &format!("{name}_actions"),
        usize::from(grm.tokens_len()),
        sg,
        out_dir,
        |state, token| match st.action(state, cfgrammar::TIdx(token as u32)) {
            Action::Error => 0,
            Action::Accept => RUNTIME_ACCEPT,
            Action::Reduce(prod) => {
                let action = reductions[usize::from(prod)];
                let rule = action as u8;
                if usize::from(grm.prod_len(prod)) == 1
                    && let Some((state, tag)) = unique_gotos[usize::from(rule)]
                    && let Action::Reduce(next) = st.action(state, cfgrammar::TIdx(token as u32))
                    && usize::from(grm.prod_len(next)) == 1
                {
                    let outer = u16::try_from(usize::from(grm.prod_to_rule(next))).unwrap();
                    RUNTIME_REDUCE | tag | outer
                } else {
                    action
                }
            }
            Action::Shift(next) => u16::try_from(usize::from(next)).unwrap() + 1,
        },
    );
    writeln!(output, "inner_rules: &{inner_rules:?},").unwrap();
    emit_gotos(output, name, grm, sg, st, out_dir);
    output.push_str("};\n");
}

fn grammar(source: &str, name: &str) -> YaccGrammar<u32> {
    let kind = YaccKind::Original(YaccOriginalActionKind::GenericParseTree);
    let ast = ASTWithValidityInfo::new(kind, source);
    let grammar = YaccGrammar::new_from_ast_with_validity_info(&ast)
        .unwrap_or_else(|errors| panic!("{name}: {errors:?}"));
    let warnings = ast.ast().warnings();
    assert!(warnings.is_empty(), "{name}: {warnings:?}");
    grammar
}

fn tables(grm: &YaccGrammar<u32>, name: &str) -> (StateGraph<u32>, StateTable<u32>) {
    let (sg, st) = from_yacc(grm, Minimiser::Pager).unwrap();
    let (sr, rr) = st.conflicts().map_or((0, 0), |c| (c.sr_len(), c.rr_len()));
    assert_eq!(
        (sr, rr),
        (grm.expect().unwrap_or(0), grm.expectrr().unwrap_or(0)),
        "{name}: unexpected shift/reduce or reduce/reduce conflicts: {:?}",
        st.conflicts(),
    );
    (sg, st)
}

/// The editor can parse PHP 7 brace-offset productions alongside modern syntax.
fn legacy_offset_source(mut grammar: String) -> String {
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
    grammar
}

fn main() {
    println!("cargo:rerun-if-changed=src/grammar.y");
    let out_dir = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let source = std::fs::read_to_string("src/grammar.y").unwrap();
    let modern = grammar(&source, "grammar.y");
    let legacy = grammar(&legacy_offset_source(source), "PHP 7 brace offsets");
    assert_eq!(modern.tokens_map(), legacy.tokens_map());
    assert_eq!(modern.eof_token_idx(), legacy.eof_token_idx());
    assert_eq!(modern.rules_len(), legacy.rules_len());
    for rule in modern.iter_rules() {
        assert_eq!(legacy.rule_name_str(rule), modern.rule_name_str(rule));
    }

    let mut s = String::from("pub static TOKENS: &[(&str, u32)] = &[\n");
    let mut entries: Vec<_> = modern.tokens_map().into_iter().collect();
    entries.sort();
    for (k, v) in entries {
        s.push_str("    (");
        s.push_str(&rust_string_literal(k));
        writeln!(s, ", {}),", u32::from(v)).unwrap();
    }
    s.push_str("];\n");
    std::fs::write(out_dir.join("token_map.rs"), s).unwrap();

    let mut s = String::from("pub static RULE_NAMES: &[&str] = &[\n");
    for rule in modern.iter_rules() {
        s.push_str("    ");
        s.push_str(&rust_string_literal(modern.rule_name_str(rule)));
        s.push_str(",\n");
    }
    s.push_str("];\n// The tree consumers use the rule IDs of the generated grammar.\n");
    s.push_str("#[allow(dead_code)]\nmod rules {\npub(super) use super::ParseNode as Node;\n");
    for rule in modern.iter_rules() {
        if !modern.rule_to_prods(rule).contains(&modern.start_prod()) {
            writeln!(
                s,
                "pub const R_{}: u32 = {};",
                modern.rule_name_str(rule).to_ascii_uppercase(),
                u32::from(rule),
            )
            .unwrap();
        }
    }
    s.push_str("}\n");
    std::fs::write(out_dir.join("rule_map.rs"), s).unwrap();

    let (modern_graph, modern_table) = tables(&modern, "grammar.y");
    let (legacy_graph, legacy_table) = tables(&legacy, "PHP 7 brace offsets");
    emit_err_table(&modern, &modern_graph, &modern_table, &out_dir);
    let mut s = format!(
        "const UNIT_PAIR: u8 = {UNIT_PAIR};\nconst BLOCK_WIDTH: usize = {BLOCK_WIDTH};\nconst ACCEPT: u16 = {RUNTIME_ACCEPT};\nconst REDUCE: u16 = {RUNTIME_REDUCE};\n",
    );
    emit_runtime_table(
        &mut s,
        "MODERN",
        &modern,
        &modern_graph,
        &modern_table,
        &out_dir,
    );
    emit_runtime_table(
        &mut s,
        "LEGACY",
        &legacy,
        &legacy_graph,
        &legacy_table,
        &out_dir,
    );
    std::fs::write(out_dir.join("grammar_tables.rs"), s).unwrap();
}

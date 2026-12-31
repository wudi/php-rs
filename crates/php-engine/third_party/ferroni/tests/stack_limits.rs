use ferroni::encodings::ONIG_ENCODING_UTF8;
use ferroni::oniguruma::{
    ONIG_MISMATCH, ONIGERR_MATCH_STACK_LIMIT_OVER, ONIGERR_RETRY_LIMIT_IN_MATCH_OVER,
    OnigOptionType as Options, OnigRegion,
};
use ferroni::{regcomp, regexec, regsyntax};

fn search(pattern: &str, subject: &str, limit: u32) -> i32 {
    let re = regcomp::onig_new(
        pattern.as_bytes(),
        Options::MULTILINE | Options::SINGLELINE,
        &ONIG_ENCODING_UTF8,
        &regsyntax::OnigSyntaxRuby,
    )
    .unwrap();
    let mut params = regexec::onig_new_match_param();
    params.match_stack_limit = limit;
    regexec::onig_search_with_param(
        &re,
        subject.as_bytes(),
        subject.len(),
        0,
        subject.len(),
        Some(OnigRegion::new()),
        Options::NONE,
        &params,
    )
    .0
}

#[test]
fn peak_stack_includes_choices_later_unwound() {
    let s = "x".repeat(500);
    for (pattern, needed, pos) in [
        ("x+x", 500, 0),
        ("(x)+(x)+", 1001, 0),
        ("x+(?=$)", 501, 0),
        ("(?<=x)x+$", 500, 1),
        (".{2,}", 499, 0),
        ("(?:x|z)+", 1002, 0),
    ] {
        assert_eq!(
            search(pattern, &s, needed - 1),
            ONIGERR_MATCH_STACK_LIMIT_OVER,
            "{pattern}"
        );
        assert_eq!(search(pattern, &s, needed), pos, "{pattern}");
        assert_eq!(search(pattern, &s, 0), pos, "{pattern}");
    }
}

#[test]
fn initial_stack_allowance_is_local_to_one_attempt() {
    let word = "y".repeat(250);
    for prefix in ["!", "😀"] {
        let s = format!("{prefix}{word}");
        assert_eq!(search(r"\w+", &s, 250), ONIGERR_MATCH_STACK_LIMIT_OVER);
        assert_eq!(search(r"\w+", &s, 251), prefix.len() as i32);
        assert_eq!(search(r"\w+", &word, 1), 0);
    }
    assert_eq!(search("y+", &"y".repeat(321), 319), 0);
    assert_eq!(
        search("y+", &"y".repeat(321), 320),
        ONIGERR_MATCH_STACK_LIMIT_OVER
    );
    assert_eq!(
        search("y+", &"y".repeat(322), 319),
        ONIGERR_MATCH_STACK_LIMIT_OVER
    );
}

#[test]
fn longest_match_uses_the_callers_option_for_anchored_results() {
    let re = regcomp::onig_new(
        b"x|xx",
        Options::FIND_LONGEST,
        &ONIG_ENCODING_UTF8,
        &regsyntax::OnigSyntaxRuby,
    )
    .unwrap();
    let mut params = regexec::onig_new_match_param();
    let anchored = |options, params: &regexec::OnigMatchParam| {
        regexec::onig_match_with_param(&re, b"xx", 2, 0, None, options, params).0
    };
    assert_eq!(anchored(Options::NONE, &params), ONIG_MISMATCH);
    assert_eq!(anchored(Options::FIND_LONGEST, &params), 2);
    params.retry_limit_in_match = 1;
    assert_eq!(
        anchored(Options::NONE, &params),
        ONIGERR_RETRY_LIMIT_IN_MATCH_OVER
    );
}

#[test]
fn retry_limit_includes_final_atomic_attempt_and_dot_exits() {
    for (pattern, needed) in [(r"x+z|x+x", 4), (r"x+x+z|x+", 10), (r"(.+)\1", 4)] {
        let re = regcomp::onig_new(
            pattern.as_bytes(),
            Options::MULTILINE | Options::SINGLELINE,
            &ONIG_ENCODING_UTF8,
            &regsyntax::OnigSyntaxRuby,
        )
        .unwrap();
        let run = |limit| {
            let mut params = regexec::onig_new_match_param();
            params.retry_limit_in_match = limit;
            regexec::onig_search_with_param(&re, b"xxxxx", 5, 0, 5, None, Options::NONE, &params).0
        };
        assert_eq!(
            run(needed - 1),
            ONIGERR_RETRY_LIMIT_IN_MATCH_OVER,
            "{pattern}"
        );
        assert_eq!(run(needed), 0, "{pattern}");
    }
}

#[test]
fn repeat_counters_and_backreference_captures_occupy_stack_entries() {
    let s = "x".repeat(500) + "y";
    for (pattern, needed) in [
        ("x{10,}", 491),
        ("x{11,}", 992),
        (".{11,}", 994),
        (r"(x+)\1", 502),
        (r"(.+)\1", 503),
        (r"(.*)\1", 504),
    ] {
        assert_eq!(
            search(pattern, &s, needed - 1),
            ONIGERR_MATCH_STACK_LIMIT_OVER,
            "{pattern}"
        );
        assert_eq!(search(pattern, &s, needed), 0, "{pattern}");
    }
}

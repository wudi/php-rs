#[test]
fn yield_from_deep_chain() {
    super::Case::new(
        "generators/yield_from_deep_chain.php",
        r#"<?php
// A `yield from` chain's execute_data frames live on the heap in PHP, not on
// the C stack, so a 50000-deep chain resumes without reaching
// the configured stack limit.
ini_set("memory_limit", "512M");

function from($i)
{
    yield $i;
}

function gen($i = 0)
{
    if ($i < 50000) {
        yield from gen(++$i);
    } else {
        yield $i;
        yield from from(++$i);
    }
}

foreach (gen() as $v) {
    var_dump($v);
}
"#,
    )
    .check(b"int(50000)\nint(50001)\n", 0);
}

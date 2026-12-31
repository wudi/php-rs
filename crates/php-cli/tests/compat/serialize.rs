#[test]
fn string_memory_limit() {
    super::Case::new("serialize/string_memory_limit.php", r#"<?php
$length = 4 * 1024 * 1024;
$payload = 's:' . $length . ':"' . str_repeat('x', $length) . '";';
ini_set('memory_limit', '10M');
var_dump(strlen(unserialize($payload)));
"#)
        .check(r#"
Fatal error: Allowed memory size of 10485760 bytes exhausted (tried to allocate 4210688 bytes) in Standard input code on line 5
Stack trace:
#0 Standard input code(5): unserialize('s:4194304:"xxxx...')
#1 {main}
"#.as_bytes(), 255);
}

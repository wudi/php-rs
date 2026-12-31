#[test]
fn encode_resource() {
    super::Case::new(
        "json/encode_resource.php",
        r#"<?php
// json_encoder.c:682: an unsupported type writes nothing, and only
// JSON_PARTIAL_OUTPUT_ON_ERROR substitutes "null"
$r = fopen(__FILE__, "r");
var_dump(json_encode($r));
var_dump(json_last_error(), json_last_error_msg());
var_dump(json_encode($r, JSON_PARTIAL_OUTPUT_ON_ERROR));
var_dump(json_last_error(), json_last_error_msg());
var_dump(json_encode([1, $r], JSON_PARTIAL_OUTPUT_ON_ERROR));
var_dump(json_last_error());
fclose($r);
"#,
    )
    .with_script()
    .check(
        r#"bool(false)
int(8)
string(21) "Type is not supported"
string(4) "null"
int(8)
string(21) "Type is not supported"
string(8) "[1,null]"
int(8)
"#
        .as_bytes(),
        0,
    );
}

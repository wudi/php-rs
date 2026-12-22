<?php
// requires: tokenizer
$plain = token_get_all("<?php \x7F");
var_dump(token_name($plain[1][0]), ord($plain[1][1]));

// TOKEN_PARSE reports deprecations only for casts reached before the error.
set_error_handler(function ($level, $message) {
    echo $message, "\n";
    return true;
});
foreach (["\x7F (integer) 1;", "(integer) 1; \x7F", "function f(\n\x01"] as $code) {
    try {
        token_get_all("<?php " . $code, TOKEN_PARSE);
    } catch (ParseError $e) {
        echo $e->getMessage(), " line ", $e->getLine(), "\n";
    }
}
restore_error_handler();

<?php
// The optimized call and the regular decoder must agree, including diagnostics.
$fn = 'htmlspecialchars';
foreach (['', 'x', 'PRODUCT #12', "a\0b\x0b", "a<>&\"'b", "café & 中文 😀",
          "&amp; &bogus; &#x41; &apos;", "a\xc3(b", "\xe2\x82"] as $s) {
    foreach ([ENT_HTML401, ENT_HTML5, ENT_XHTML, ENT_XML1] as $doc) {
        foreach ([ENT_NOQUOTES, ENT_COMPAT, ENT_QUOTES | ENT_SUBSTITUTE,
                  ENT_QUOTES | ENT_IGNORE, ENT_QUOTES | ENT_DISALLOWED] as $bits) {
            $flags = $doc | $bits;
            foreach ([true, false] as $double) {
                $a = htmlspecialchars($s, $flags, 'UTF-8', $double);
                $b = $fn($s, $flags, 'uTf-8', $double);
                $c = htmlspecialchars(flags: $flags, string: $s, double_encode: $double);
                if ($a !== $b || $a !== $c) echo "dispatch mismatch\n";
                echo bin2hex($a), "\n";
            }
        }
    }
}
set_error_handler(function ($severity, $message) {
    echo $severity, " ", $message, "\n";
    return true;
});
foreach (["", "ok&"] as $input) {
    var_dump(htmlspecialchars($input, ENT_QUOTES, 'unknown'),
             htmlentities($input, ENT_QUOTES, 'unknown'),
             htmlspecialchars($input, ENT_QUOTES, "UTF-8\0suffix"));
}
ini_set('default_charset', 'ISO-8859-1');
foreach ([null, "", "ISO-8859-1", "UTF-8", "\0UTF-8"] as $enc) {
    echo bin2hex(htmlspecialchars("\xe9<", ENT_QUOTES | ENT_SUBSTITUTE, $enc)), "\n";
}
restore_error_handler();
$s = str_repeat("ab", 6);
$out = htmlspecialchars($s);
debug_zval_dump($out);
$out[0] = '!';
var_dump($s, $out);
ini_set('default_charset', 'UTF-8');
$tests = [
    '&', '&&', '&z34; &X39; &#39; &amp;&lt;&quot;&apos;',
    '&nbsp; &copy; &NotEqualTilde; &#x1f600; &#99999999;',
    '&bad&copy;&#xZZ;&amp; &Aacute; &#0;&#13;&#xD800;',
    'a&#' . str_repeat('0', 100) . '34;b&missing',
    str_repeat('&', 127) . '&amp;',
];
foreach ([ENT_HTML401, ENT_XHTML, ENT_XML1, ENT_HTML5] as $doc) {
    foreach ([ENT_NOQUOTES, ENT_COMPAT, ENT_QUOTES] as $bits) {
        foreach ($tests as $text) {
            $flags = $doc | $bits;
            echo bin2hex(htmlspecialchars_decode($text, $flags)), ' ',
                 bin2hex(html_entity_decode($text, $flags, 'UTF-8')), ' ',
                 bin2hex(htmlspecialchars($text, $flags, 'UTF-8', false)), "\n";
        }
    }
}
var_dump(html_entity_decode('plain', ENT_QUOTES, 'unknown'));
// XHTML has a different apostrophe representation in the full entity table.
foreach ([ENT_HTML401, ENT_XML1, ENT_XHTML, ENT_HTML5] as $doc) {
    $flags = $doc | ENT_QUOTES;
    var_dump(htmlentities("'", $flags), htmlspecialchars("'", $flags),
             get_html_translation_table(HTML_ENTITIES, $flags)["'"]);
}
ini_set('html_errors', '1');
set_error_handler(function ($level, $message) { echo $level, " ", $message, "\n"; });
htmlspecialchars('ok', ENT_QUOTES, '<unknown>');
restore_error_handler();

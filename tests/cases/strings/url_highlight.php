<?php
// ext/standard/url.c encode/decode, strtok state, str_rot13, highlight_string
var_dump(rawurlencode("a b~c!d/e?f"));
var_dump(urlencode("a b~c"));
var_dump(rawurldecode("a%20b%zz%2"));
var_dump(urldecode("a+b%20c"));

var_dump(str_rot13("Hello, World! 123 abcXYZ"));
var_dump(str_rot13(""));

$s = "a,b,,c";
var_dump(strtok($s, ","), strtok(","), strtok(","), strtok(","), strtok(","));

var_dump(highlight_string("<?php // x\n\$a = 1; # y\n/* z */ ?>", true));

// the scanner slot survives ordinary statements but a `}` or a list element
// consumes it
/** fn doc */
$x = 1;
function withDoc()
{
}
var_dump((new ReflectionFunction('withDoc'))->getDocComment());

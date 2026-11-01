<?php
// Flexible heredoc/nowdoc indentation: the closing label's indent is stripped
// from every body line, and a body line that cannot reach it is a parse error.

echo <<<TXT
    a
     b
    TXT;
echo "\n";

// a whitespace-only line does not need the full indentation
echo <<<TXT
    a

    b
    TXT;
echo "\n";

// tabs and spaces in the body must match the closing label's own indent
echo <<<TXT
	a
		b
	TXT;
echo "\n";

// an empty body is fine
var_dump(<<<TXT
TXT);

// a nested heredoc keeps its own indentation
var_dump(<<<OUTER
    [${<<<INNER
        x
        INNER}]
    OUTER);

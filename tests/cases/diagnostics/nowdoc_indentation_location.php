<?php
// A nowdoc has no scan-ahead, so its indentation error comes from
// strip_heredoc_indentation and keeps the compiled file and body line.
echo <<<'EOT'
$foo
 EOT;

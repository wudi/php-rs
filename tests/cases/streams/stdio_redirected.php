<?php
$stdout = tmpfile();
$stderr = tmpfile();
$code = <<<'PHP'
fwrite(STDOUT, 'output');
fwrite(STDERR, 'error');
$sizes = [fstat(STDOUT)['size'], fstat(STDERR)['size']];
$rewound = rewind(STDOUT);
$copy = stream_get_contents(STDOUT);
var_dump($sizes, $rewound, $copy);
PHP;
$process = proc_open([PHP_BINARY, '-n', '-r', $code], [1 => $stdout, 2 => $stderr], $pipes);
var_dump(proc_close($process));
rewind($stdout);
rewind($stderr);
echo stream_get_contents($stdout);
var_dump(stream_get_contents($stderr));

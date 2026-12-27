<?php
function unpackQuery($query, &$output) {
    return parse_str($query, $output);
}

for ($i = 0; $i < 150; ++$i) {
    $out = 'previous';
    unpackQuery('key=value', $out);
}
$alias =& $out;
foreach ([
    '', 'a=1&&b&=ignored&a=2&', '0=x&-5=y&01=z',
    'a+b=x+y&c.d=%2B%26&%65=%00%FF&bad=%Q',
    'list%5B%5D=one&list[]=two&nested[k][j]=v',
    'a=b&a[]=c&a[2]=d&b[]=a&b=c',
    'q=' . str_repeat('x', 254), 'q=' . str_repeat('x', 255),
] as $query) {
    $out = null;
    var_dump(unpackQuery($query, $out), $alias);
}
$out = 'self=ok';
parse_str($out, $out);
var_dump($alias);
parse_str(result: $out, string: 'x=a+b');
var_dump($alias);
class PreviousQuery {
    public function __destruct() { echo "retired\n"; }
}
$out = new PreviousQuery;
unpackQuery('done=yes', $out);
var_dump($alias);

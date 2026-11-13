<?php
foreach ([
    '', 'plain text', '<p>one</p><strong>two</strong>',
    '<title>x</title><p>one</p>',
    '<!--before--><head><title>x</title></head><p>one</p>',
    '<html><body>one</body></html><!--after-->',
    '<!--before--><body><head><html>one</html></head></body><!--after-->',
    '<script>"<body>"</script><p>one</p>',
] as $source) {
    $doc = Dom\HTMLDocument::createFromString($source, LIBXML_HTML_NOIMPLIED | LIBXML_NOERROR);
    var_dump($doc->saveHTML(), $doc->documentElement?->namespaceURI);
}

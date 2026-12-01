<?php
// requires: iconv

$options = ['input-charset' => 'ISO-8859-1', 'output-charset' => 'ISO-8859-1'];
var_dump(iconv_mime_encode('', '', $options));
$options['scheme'] = 'Q';
var_dump(iconv_mime_encode('Subject', '', $options));
$options['line-length'] = 35;
$options['line-break-chars'] = "\n";
var_dump(iconv_mime_encode('An-Extended-Subject', '', $options));

<?php
// requires: xsl
// requires: zlib

$root = '<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">';
$close = '</xsl:stylesheet>';
$output = '<xsl:output method="xml" encoding="ISO-8859-1" indent="no"/>';
$dir = tempnam(sys_get_temp_dir(), 'xsl-include');
unlink($dir);
mkdir($dir);
mkdir("$dir/nested");
$cwd = getcwd();

try {
    $template = '<xsl:template match="/"><out><xsl:value-of select="/root"/></out></xsl:template>';
    file_put_contents("$dir/nested/template.xsl", $root.$template.$close);
    file_put_contents("$dir/nested/wrapper.xsl", $root.'<xsl:include href="template.xsl"/>'.$close);
    file_put_contents("$dir/template.xsl.gz", gzencode($root.$output.$template.$close));
    chdir($dir);

    $input = new DOMDocument();
    $input->loadXML('<root>été</root>');
    foreach (['nested/wrapper.xsl', 'compress.zlib://template.xsl.gz'] as $href) {
        $sheet = new DOMDocument();
        $sheet->loadXML($root.$output.'<xsl:include href="'.$href.'"/>'.$close);
        $processor = new XSLTProcessor();
        var_dump($processor->importStylesheet($sheet));
        var_dump(bin2hex($processor->transformToXML($input)));
        ob_start();
        $written = $processor->transformToURI($input, 'php://output');
        $contents = ob_get_clean();
        var_dump($written, bin2hex($contents));
    }
} finally {
    chdir($cwd);
    unlink("$dir/template.xsl.gz");
    unlink("$dir/nested/wrapper.xsl");
    unlink("$dir/nested/template.xsl");
    rmdir("$dir/nested");
    rmdir($dir);
}

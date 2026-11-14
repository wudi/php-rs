<?php
// requires: xsl zlib

$root = '<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">';
$close = '</xsl:stylesheet>';
$output = '<xsl:output method="xml" encoding="ISO-8859-1" indent="no"/>';
$dir = tempnam(sys_get_temp_dir(), 'xsl-include');
unlink($dir);
mkdir($dir);
mkdir("$dir/nested");
$cwd = getcwd();

try {
    $template = "<xsl:template match=\"/\">\r\n<out\r label=\"source\">"
        ."<xsl:apply-templates select=\"root/item\"/>\n"
        ."<item php-rs-source-line-0=\"user attribute\"/></out></xsl:template>\n"
        .'<xsl:template match="item"><item><xsl:value-of select="."/></item></xsl:template>';
    file_put_contents("$dir/nested/template.xsl", $root."\n\n".$template.$close);
    file_put_contents("$dir/nested/wrapper.xsl", $root.'<xsl:include href="template.xsl"/>'.$close);
    file_put_contents("$dir/template.xsl.gz", gzencode($root.$output."\n".$template.$close));
    chdir($dir);

    $input = new DOMDocument();
    $input->loadXML('<root><item>été</item><item>hiver</item></root>');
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
        $result = $processor->transformToDoc($input);
        var_dump(bin2hex($result->saveXML()));
        foreach ($result->getElementsByTagName('*') as $element) {
            var_dump($element->tagName, $element->getLineNo());
        }
    }
} finally {
    chdir($cwd);
    unlink("$dir/template.xsl.gz");
    unlink("$dir/nested/wrapper.xsl");
    unlink("$dir/nested/template.xsl");
    rmdir("$dir/nested");
    rmdir($dir);
}

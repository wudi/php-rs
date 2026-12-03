<?php
// requires: yaml
final class YamlFixture {
    public function __construct(public string $text) {}
}

$callbacks = [
    YamlFixture::class => static fn($value) => ['tag' => '!fixture', 'data' => $value->text],
];
$value = ['yes' => 'false', 'text' => "第一行\n第二行\n", 'fixture' => new YamlFixture('example')];
echo yaml_emit($value, YAML_UTF8_ENCODING, YAML_LN_BREAK, $callbacks);
echo bin2hex(yaml_emit([1, 2], YAML_UTF16LE_ENCODING, YAML_CRLN_BREAK)), "\n";
$path = tempnam(sys_get_temp_dir(), 'yaml');
try {
    var_dump(yaml_emit_file($path, $value, YAML_UTF8_ENCODING, YAML_LN_BREAK, $callbacks));
    var_dump(yaml_parse_file($path), yaml_parse_url('file://' . $path));
} finally {
    unlink($path);
}
var_dump(yaml_parse_file('php://memory'));
var_dump(yaml_emit_file('data://text/plain,yaml', []));
var_dump(ini_set('yaml.output_indent', '2z'));
ini_restore('yaml.output_indent');

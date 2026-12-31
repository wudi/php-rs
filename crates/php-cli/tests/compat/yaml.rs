#[cfg(feature = "ext-yaml")]
#[test]
fn emit() {
    super::Case::new("yaml/emit.php", r#"<?php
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
"#)
        .check(r#"---
"yes": "false"
text: |
  第一行
  第二行
fixture: !fixture example
...
fffe2d002d002d000d000a002d00200031000d000a002d00200032000d000a002e002e002e000d000a00
bool(true)
array(3) {
  ["yes"]=>
  string(5) "false"
  ["text"]=>
  string(20) "第一行
第二行
"
  ["fixture"]=>
  string(7) "example"
}
array(3) {
  ["yes"]=>
  string(5) "false"
  ["text"]=>
  string(20) "第一行
第二行
"
  ["fixture"]=>
  string(7) "example"
}

Warning: yaml_parse_file(php://memory): Failed to open stream: No such file or directory in Standard input code on line 20
bool(false)

Warning: yaml_emit_file(data://text/plain,yaml): Failed to open stream: No such file or directory in Standard input code on line 21
bool(false)

Warning: Invalid "yaml.output_indent" setting. Invalid quantity "2z": unknown multiplier "z", interpreting as "2" for backwards compatibility in Standard input code on line 22
string(1) "2"
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-yaml")]
#[test]
fn parse() {
    super::Case::new("yaml/parse.php", r#"<?php
// requires: yaml
$yaml = <<<'YAML'
---
defaults: &defaults {enabled: yes, mode: 0755}
build: {<<: *defaults, mode: 0x20, delay: 1:20}
alias: *defaults
extension: !value sample
---
list: [null, "on", off, !!binary aGVsbG8=]
YAML;

ini_set('yaml.decode_binary', '1');
$callbacks = [
    '!value' => static fn($value, $tag, $style) => [$value, $tag, $style],
];
$docs = yaml_parse($yaml, -1, $count, $callbacks);
var_dump($count, $docs);
$docs[0]['alias']['enabled'] = false;
var_dump($docs[0]['defaults']['enabled']);
var_dump(yaml_parse($yaml, 1, $count), $count);
var_dump(yaml_parse("[a, b", 0, $count), $count);
var_dump(yaml_parse('[{[one, two]: value}, final]'));
ini_set('yaml.decode_timestamp', '1');
date_default_timezone_set('UTC');
var_dump(yaml_parse('2001-12-15T02:59:43.1Z'));
$parameters = (new ReflectionFunction('yaml_parse'))->getParameters();
foreach ($parameters as $parameter) {
    var_dump($parameter->getName(), $parameter->isPassedByReference(), $parameter->isDefaultValueAvailable());
}
"#)
        .check(r#"int(2)
array(2) {
  [0]=>
  array(4) {
    ["defaults"]=>
    &array(2) {
      ["enabled"]=>
      bool(true)
      ["mode"]=>
      int(493)
    }
    ["build"]=>
    array(3) {
      ["enabled"]=>
      bool(true)
      ["mode"]=>
      int(32)
      ["delay"]=>
      int(80)
    }
    ["alias"]=>
    &array(2) {
      ["enabled"]=>
      bool(true)
      ["mode"]=>
      int(493)
    }
    ["extension"]=>
    array(3) {
      [0]=>
      string(6) "sample"
      [1]=>
      string(6) "!value"
      [2]=>
      int(1)
    }
  }
  [1]=>
  array(1) {
    ["list"]=>
    array(4) {
      [0]=>
      NULL
      [1]=>
      string(2) "on"
      [2]=>
      bool(false)
      [3]=>
      string(5) "hello"
    }
  }
}
bool(false)
array(1) {
  ["list"]=>
  array(4) {
    [0]=>
    NULL
    [1]=>
    string(2) "on"
    [2]=>
    bool(false)
    [3]=>
    string(5) "hello"
  }
}
int(2)

Warning: yaml_parse(): parsing error encountered during parsing: did not find expected ',' or ']' (line 2, column 1), context while parsing a flow sequence (line 1, column 1) in Standard input code on line 22
bool(false)
int(0)

Warning: yaml_parse(): Illegal offset type array (line 2, column 1) in Standard input code on line 23
array(2) {
  [0]=>
  array(0) {
  }
  [1]=>
  string(5) "final"
}
int(1008385183)
string(5) "input"
bool(false)
bool(false)
string(3) "pos"
bool(false)
bool(false)
string(5) "ndocs"
bool(true)
bool(false)
string(9) "callbacks"
bool(false)
bool(false)
"#.as_bytes(), 0);
}

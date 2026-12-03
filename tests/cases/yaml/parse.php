<?php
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

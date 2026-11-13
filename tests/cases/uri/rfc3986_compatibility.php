<?php
use Uri\Rfc3986\Uri;

$uri = new Uri('HTTP://[::ffff:192.0.2.1]:0000000000000000000080/a/%2e%2e/b?%7e#');
var_dump($uri->getRawHost(), $uri->getHost(), $uri->getPort());
var_dump($uri->toRawString(), $uri->toString());
var_dump((new Uri('foo:a/b#old'))->resolve('%2e%2e/x')->toRawString());
var_dump((new Uri('/'))->withHost('example.test')->toRawString());
var_dump((new Uri('./first:segment'))->withHost('example.test')->getPath());
var_dump((new Uri('a/../..'))->withHost('example.test')->getPath());

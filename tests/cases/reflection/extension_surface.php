<?php
// ReflectionExtension: version, dependencies, class/function/constant
// enumeration in registration order, INI entries and __toString.
$e = new ReflectionExtension('reflection');
var_dump($e->getVersion());
var_dump($e->isPersistent(), $e->isTemporary());
var_dump($e->getDependencies());
var_dump((new ReflectionExtension('standard'))->getDependencies());
$names = $e->getClassNames();
var_dump($names[0], $names[5], count($names));
$classes = $e->getClasses();
var_dump($classes['ReflectionClass']->getName());
$s = new ReflectionExtension('standard');
var_dump($s->getConstants()['CONNECTION_NORMAL']);
var_dump($s->getFunctions()['sleep']->getName());
var_dump((new ReflectionExtension('standard'))->getINIEntries()['user_agent']);
echo (string)new ReflectionExtension('reflection'), "\n";

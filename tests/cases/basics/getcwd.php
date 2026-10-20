<?php
$cwd = getcwd();
var_dump(is_string($cwd));
var_dump($cwd === getcwd());
var_dump(chdir('tests'));
var_dump(getcwd() === $cwd . '/tests');
var_dump(include 'cases/basics/inc_helper.php');
var_dump($x);
var_dump(chdir($cwd));
var_dump(getcwd() === $cwd);

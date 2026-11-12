<?php
// requires: pdo pdo_sqlite
$db=new PDO('sqlite::memory:');
$s=$db->prepare("select 1 as a union all select 2");
$o=new stdClass;
$s->setFetchMode(PDO::FETCH_INTO,$o);
$s->execute();
var_dump($s->fetchAll(PDO::FETCH_ASSOC));
$s->execute();
var_dump($s->fetch() === $o, $o);

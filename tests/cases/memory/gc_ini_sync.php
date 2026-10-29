<?php
// gc_enable()/gc_disable() go through the zend.enable_gc INI entry, so
// ini_get() follows them; ini_set() parses the value like
// zend_ini_parse_bool (zend_builtin_functions.c:186, zend.c:122).
gc_disable();
var_dump(gc_enabled(), ini_get('zend.enable_gc'));
gc_enable();
var_dump(gc_enabled(), ini_get('zend.enable_gc'));
ini_set('zend.enable_gc', '0');
var_dump(gc_enabled(), ini_get('zend.enable_gc'));
ini_set('zend.enable_gc', 'off');
var_dump(gc_enabled());
ini_set('zend.enable_gc', 'on');
var_dump(gc_enabled());
ini_set('zend.enable_gc', '1');
var_dump(gc_enabled(), ini_get('zend.enable_gc'));

<?php
// only -d values reach the configuration hash; ini_set does not
var_dump(get_cfg_var('precision'));
var_dump(get_cfg_var('session.use_cookies'));
ini_set('precision', 6);
var_dump(get_cfg_var('precision'));
var_dump(get_cfg_var('no.such.directive'));

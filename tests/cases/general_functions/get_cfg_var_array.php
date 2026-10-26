<?php
// -d name[offset]=value builds an array in the configuration hash; ini_get()
// never sees it
var_dump(get_cfg_var('ary'));
var_dump(get_cfg_var('ary2'));
var_dump(ini_get('ary'));

<?php
// html_errors formats error messages for the browser: the docref link only
// appears when docref_root is set, its visible text carries docref_ext, and
// the message itself is escaped with ENT_COMPAT (single quotes survive).
ini_set('html_errors', '1');
ini_set('docref_root', '/');
ini_set('docref_ext', '.html');
// fixed, so the message does not carry the build's compiled-in default path
ini_set('include_path', '.');
error_reporting(E_ALL);
include 'no_such_file_html.php';
echo "after\n";

<?php
// $sections_needed, $as_arrays, $read_thumbnail, the INI defaults and the
// extension metadata exif registers.
$f = __DIR__ . '/image018.tiff';
echo "== sections_needed\n";
var_dump(exif_read_data($f, 'COMPUTED'));
var_dump(exif_read_data($f, 'FILE,EXIF') !== false);
var_dump(exif_read_data($f, 'GPS'));
var_dump(exif_read_data($f, 'NOPE'));

echo "== as_arrays\n";
$a = exif_read_data($f, null, true);
var_dump(isset($a['IFD0']), isset($a['EXIF']), array_keys($a['IFD0'])[0]);
$b = exif_read_data($f);
var_dump(array_key_exists('IFD0', $b), $b['Make']);

echo "== read_thumbnail\n";
$t = exif_read_data(__DIR__ . '/nokia.jpg', null, false, true);
var_dump(isset($t['THUMBNAIL']['THUMBNAIL']), strlen($t['THUMBNAIL']['THUMBNAIL']));
$t = exif_read_data(__DIR__ . '/nokia.jpg');
var_dump(isset($t['THUMBNAIL']['THUMBNAIL']));

echo "== ini\n";
var_dump(ini_get('exif.encode_unicode'), ini_get('exif.decode_unicode_intel'));
var_dump(ini_get('exif.decode_unicode_motorola'), ini_get('exif.encode_jis'));
var_dump(ini_set('exif.encode_unicode', 'UTF-8'));
var_dump(ini_get('exif.encode_unicode'));
var_dump(@ini_set('exif.encode_unicode', 'no-such-encoding'));
var_dump(ini_get('exif.encode_unicode'));
var_dump(count(ini_get_all('exif')));

echo "== metadata\n";
var_dump(extension_loaded('exif'), in_array('exif', get_loaded_extensions(), true));
var_dump(phpversion('exif') === PHP_VERSION, EXIF_USE_MBSTRING);
// shortcut: get_extension_funcs() has no per-module attribution yet, so only
// the module's existence is checked here
var_dump(is_array(get_extension_funcs('exif')), get_extension_funcs('nope'));

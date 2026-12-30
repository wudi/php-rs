<?php
// requires: gettext
if (!setlocale(LC_ALL, 'en_US.UTF-8', 'C.UTF-8')) {
    echo "skip: no UTF-8 locale\n";
    return;
}
putenv('LC_ALL=en_US.UTF-8');
putenv('LANGUAGE=zz_ZZ.UTF-8:fr_FR.UTF-8');
$root = sys_get_temp_dir() . '/phprs-mo-' . bin2hex(random_bytes(8));
$dir = "$root/fr/LC_MESSAGES";
mkdir($dir, 0700, true);
function catalog($order) {
    $keys = ["", "fruit\0fruits", "single"];
    $values = [
        "Content-Type: text/plain; charset=ISO-8859-1\nPlural-Forms: nplurals=3; plural=n==1 ? 0 : n%10==2 && n%100!=12 ? 1 : 2;\n",
        "p\xeache\0deux\0plus", "caf\xe9"
    ];
    $header = pack($order . '*', 0x950412de, 0, 3, 28, 52, 0, 0);
    $data = "";
    foreach ([$keys, $values] as $table) {
        foreach ($table as $text) {
            $header .= pack($order . '*', strlen($text), 76 + strlen($data));
            $data .= $text . "\0";
        }
    }
    return $header . $data;
}
foreach (["V","N"] as $domain) {
    file_put_contents("$dir/$domain.mo", catalog($domain));
    bindtextdomain($domain, $root);
    textdomain($domain);
    bind_textdomain_codeset($domain, "UTF-8");
    foreach ([0,1,2,12,22,-1] as $n) {
        var_dump(ngettext("fruit", "other", $n));
    }
    var_dump(_("fruit\0ignored"), ngettext('single','many',2));
    var_dump(gettext("miss\0suffix"), ngettext("miss\0suffix", "many\0suffix", 2));
    var_dump(bin2hex(gettext("single")));
    bind_textdomain_codeset($domain, "ISO-8859-1");
    var_dump(bin2hex(gettext("single")));
    unlink("$dir/$domain.mo");
}
file_put_contents("$dir/bad.mo", substr(catalog("V"), 0, 40));
bindtextdomain('bad', $root);
var_dump(dgettext('bad', 'single'));
unlink("$dir/bad.mo");
rmdir($dir);
rmdir("$root/fr");
rmdir($root);

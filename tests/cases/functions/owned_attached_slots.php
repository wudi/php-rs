<?php
$fixture=tempnam(sys_get_temp_dir(),'owned-frame-');
file_put_contents($fixture,'<?php $local .= ":include"; $created="new"; return [$local,$argument];');
function ownedAttachedSlots($fixture,$argument) {
    $local='start';
    $included=include $fixture;
    $evaluated=eval('$local .= ":eval"; $argument .= ":changed"; return [$local,$created];');
    return [$included,$evaluated,$local,$argument,$created];
}
try {
    echo json_encode(ownedAttachedSlots($fixture,'argument')),"\n";
    echo json_encode(ownedAttachedSlots($fixture,'again')),"\n";
} finally { unlink($fixture); }

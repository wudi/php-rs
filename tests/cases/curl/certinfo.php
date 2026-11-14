<?php
$handle = curl_init('https://localhost/');
curl_setopt($handle, CURLOPT_CERTINFO, true);
var_dump(curl_getinfo($handle, CURLINFO_CERTINFO));
var_dump(curl_getinfo($handle)['certinfo']);

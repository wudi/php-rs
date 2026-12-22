<?php
// One complete batch per request. Keep the framework entry point unchanged.
// Exclude its variable timing field from the byte-for-byte response check.
$argv = [__FILE__, '1'];
ob_start();
require __DIR__ . '/frameworks/laravel_collections.php';
$payload = json_decode(ob_get_clean(), true, flags: JSON_THROW_ON_ERROR);
if (array_keys($payload) !== ['ms', 'check'] || $payload['ms'] <= 0) {
    throw new RuntimeException('Unexpected Laravel benchmark response');
}
echo json_encode($payload['check'], JSON_THROW_ON_ERROR), "\n";

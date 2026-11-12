<?php
// requires: curl
class CurlCallbackReceiver {
    public function __construct(private CurlHandle $handle) {}

    public function write(CurlHandle $handle, string $data): int {
        curl_setopt($handle, CURLOPT_WRITEFUNCTION, null);
        return strlen($data);
    }

    public function __destruct() {
        try {
            curl_reset($this->handle);
        } catch (Error $error) {
            echo $error->getMessage(), "\n";
        }
        curl_setopt($this->handle, CURLOPT_WRITEFUNCTION, static function ($handle, $data) {
            echo "Replacement callback ran\n";
            return strlen($data);
        });
    }
}

$handle = curl_init('file://' . __FILE__);
curl_setopt($handle, CURLOPT_WRITEFUNCTION, [new CurlCallbackReceiver($handle), 'write']);
var_dump(curl_exec($handle), curl_exec($handle));

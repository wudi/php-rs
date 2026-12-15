<?php
// PHP and php-rs publish different Opcache product names. Compare the label
// only after querying the runtime by its own name. The CLI branding test
// checks the exact spelling used by php-rs.
function moduleLabel(string $name): string {
    static $product;
    $product ??= opcache_get_configuration()['version']['opcache_product_name'];
    return $name === $product ? 'Opcache' : $name;
}

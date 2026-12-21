<?php
define('DB_NAME', 'showcase');
define('DB_USER', 'showcase');
define('DB_PASSWORD', password());
define('DB_HOST', 'mysql');
define('DB_CHARSET', 'utf8mb4');
define('DB_COLLATE', '');
define('DISABLE_WP_CRON', true);
define('WP_HTTP_BLOCK_EXTERNAL', true);
define('DISALLOW_FILE_MODS', true);
define('WP_HOME', 'https://examples.php-rs.com/wordpress');
define('WP_SITEURL', WP_HOME);
define('WP_USE_THEMES', false);
foreach (['AUTH', 'SECURE_AUTH', 'LOGGED_IN', 'NONCE'] as $purpose) {
    foreach (['_KEY', '_SALT'] as $suffix) {
        define($purpose . $suffix, hash_hmac('sha256', $purpose . $suffix, DB_PASSWORD));
    }
}
$table_prefix = 'wp_';
require ABSPATH . 'wp-settings.php';

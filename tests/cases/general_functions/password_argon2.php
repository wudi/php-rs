<?php
// Argon2 v16 hashes of "sample", with and without the optional version field.
$legacy = [
    'argon2i' => '$argon2i$m=8,t=1,p=1$c2FtcGxlLXNhbHQtMTIzNA$UUm5lt1/7akrt5hzTyOHXEg3GCvbQsC69kqtg6CmqfA',
    'argon2id' => '$argon2id$m=8,t=1,p=1$c2FtcGxlLXNhbHQtMTIzNA$qCtDJkqCebc41j/zXck/ViAZxmf3s0isX9te7Nh6cK0',
];
foreach ($legacy as $algo => $hash) {
    $explicit = str_replace('$m=', '$v=16$m=', $hash);
    foreach ([$hash, $explicit] as $encoded) {
        var_dump(password_verify('sample', $encoded), password_verify('wrong', $encoded));
        var_dump(password_get_info($encoded), password_needs_rehash($encoded, $algo));
        var_dump(password_needs_rehash($encoded, $algo, ['memory_cost' => 8, 'time_cost' => 1]));
    }

    foreach (['m=08,t=1,p=1', 't=1,m=8,p=1', 'm=8,t=1,p=1,x=1'] as $cost) {
        var_dump(password_verify('sample', str_replace('m=8,t=1,p=1', $cost, $explicit)));
    }
    var_dump(password_verify('sample', $explicit . '='));
    var_dump(password_verify('sample', $explicit . "\0suffix"));
    var_dump(password_verify('sample', str_replace('v=16', 'v=19', $explicit)));

    // PHP keeps fields scanned before a malformed or missing parameter.
    foreach (['v=19$m=33,t=2', 'v=19$m=9,t=3,p=4tail', 'v=19$m=12,bad'] as $fields) {
        $partial = '$' . $algo . '$' . $fields;
        var_dump(password_get_info($partial), password_needs_rehash($partial, $algo));
    }

    $opts = ['memory_cost' => 33, 'time_cost' => 2, 'threads' => 2];
    $password = "a\0b\xff";
    $fresh = password_hash($password, $algo, $opts);
    var_dump(explode('$', $fresh)[2], strlen($fresh), password_get_info($fresh));
    var_dump(password_verify($password, $fresh), password_verify('a', $fresh));
    var_dump(password_needs_rehash($fresh, $algo, $opts));

    foreach ([-1, 0, 2, 16777216] as $threads) {
        try {
            password_hash('test', $algo, ['memory_cost' => 8, 'time_cost' => 1, 'threads' => $threads]);
        } catch (ValueError $e) {
            echo $e->getMessage(), "\n";
        }
    }
}

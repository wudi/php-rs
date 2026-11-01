<?php
// password_hash() family: verification against fixed hashes, algorithm
// identification, cost handling and the argument checks. Hashing itself
// draws a fresh salt, so only the shape of a fresh hash is checked.
$bcrypt = '$2y$10$MTIzNDU2Nzg5MDEyMzQ1Nej0NmcAWSLR.oP7XOR9HD/vjUuOj100y';

var_dump(password_get_info($bcrypt));
var_dump(password_get_info('$1$rasmusle$rISCgZzpwk3UhDidwXvin0'));
var_dump(password_get_info('$argon2i$v=19$m=65536,t=3,p=1$SWhIcG5MT21Pc01PbWdVZw$WagZELICsz7jlqOR2YzoEVTWb2oOX1tYdnhZYXxptbU'));

var_dump(password_verify('password', '$1$rasmusle$rISCgZzpwk3UhDidwXvin0'));
var_dump(password_verify('wrong', '$1$rasmusle$rISCgZzpwk3UhDidwXvin0'));
var_dump(password_verify('test', '$argon2i$v=19$m=65536,t=3,p=1$OEVjWWs2Z3YvWlNZQ0ZmNw$JKin7ahjmh8JYvMyFcXri0Ss/Uvd3uYpD7MG6C/5Cy0'));

var_dump(password_needs_rehash($bcrypt, PASSWORD_BCRYPT));
var_dump(password_needs_rehash($bcrypt, PASSWORD_BCRYPT, ['cost' => 10]));
var_dump(password_needs_rehash($bcrypt, PASSWORD_BCRYPT, ['cost' => 11]));
var_dump(password_needs_rehash($bcrypt, 'nope'));
var_dump(password_needs_rehash('', PASSWORD_BCRYPT));

var_dump(password_algos());

$h = password_hash('secret', PASSWORD_BCRYPT, ['cost' => 4]);
var_dump(strlen($h), substr($h, 0, 7), password_verify('secret', $h));

foreach (['cost' => 3, 'cost' => 32] as $opts) {
    try {
        password_hash('secret', PASSWORD_BCRYPT, $opts);
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
try {
    password_hash('secret', 'nope');
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    password_hash("a\0b", PASSWORD_BCRYPT);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}

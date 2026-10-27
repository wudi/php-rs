<?php
// requires: posix
// user/group database lookups (shapes are compared against the reference;
// only the current user/group and root are printed in full)
$gid = posix_getgid();
$grp = posix_getgrgid($gid);
var_dump(is_array($grp));
var_dump($grp['gid']);
print_r(posix_getgrgid(0));
var_dump(posix_getgrnam($grp['name'])['gid']);
var_dump(posix_getgrnam(''));
var_dump(posix_getgrnam('no_such_group_zzz'));
$uid = posix_geteuid();
$pw = posix_getpwuid($uid);
var_dump(is_array($pw));
var_dump($pw['uid'], $pw['gid']);
var_dump($pw['name'] === posix_getpwnam($pw['name'])['name']);
var_dump(posix_getpwnam(''));
var_dump(posix_getpwnam('no_such_user_zzz'));
print_r(posix_getpwuid(0));
$groups = posix_getgroups();
var_dump(is_array($groups));
var_dump(posix_initgroups('', 0));
var_dump(posix_getlogin() === false || is_string(posix_getlogin()));

<?php
// strcmp returns memcmp's byte difference, %o/%x/%b ignore precision
// (append2n passes max_width 0), and sscanf's %u wraps like strtoul.
var_dump(strcmp('a', 'A'), strcmp('a', 'a'), strcmp('ab', 'a'));
var_dump(sprintf('%.3o', 5), sprintf('%04.4o', 5), sprintf('%10.4x', 0x123456));
var_dump(substr_compare('abc', 'ABCD', 0, 2), substr_compare('abc', 'abd', 0));
var_dump(sprintf('%.3d', 5), sprintf('%.3s', 'abcde'));
sscanf('18446744073709551615', '%u', $u);
var_dump($u);
sscanf('-5', '%u', $neg);
var_dump($neg);

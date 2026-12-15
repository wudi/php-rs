<?php
// PHP validates declare(encoding=...) while parsing: every unsupported name
// warns, a non-literal is a CompileError, and the last supported one wins.
// The differential suite runs with -n, so multibyte scanning is off here and the
// "ignored" warning is what this case pins down.
declare(encoding = 1);
declare(encoding = 'utf-8');
declare(encoding = M_PI);
echo "unreachable\n";

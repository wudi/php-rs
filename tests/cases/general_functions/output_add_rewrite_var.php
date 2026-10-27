<?php
// output_add_rewrite_var() (url_scanner_ex.re): href and form rewriting with
// a host whitelist, the hidden inputs, and output_reset_rewrite_vars().
ini_set('url_rewriter.tags', 'a=href,area=href,frame=src,form=');
ini_set('url_rewriter.hosts', 'php.net,www.php.net');
output_add_rewrite_var('<name>', '<value>');
?>
<a href=""> </a>
<a href="./foo.php"> </a>
<a href="//php.net/foo.php"> </a>
<a href="http://php.net/foo.php"> </a>
<a href="bad://php.net/foo.php"> </a>
<a href="//www.php.net/foo.php"> </a>

<form method="get"> </form>
<form action="./foo.php" method="get"> </form>
<form action="http://php.net/bar.php" method="get"> </form>
<form action="bad://php.net/bar.php" method="get"> </form>
<?php
output_add_rewrite_var('<n2>', '<v2>');
?>
<a href="./y.php"> </a>
<?php
output_reset_rewrite_vars();
?>
<a href="./z.php"> </a>

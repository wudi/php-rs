<?php
// url_scanner_ex.re: the rewriter's default tag lists decide which tags are
// rewritten; only <form> gets the hidden input, and only with form= enabled
var_dump(ini_get("url_rewriter.tags"), ini_get("session.trans_sid_tags"));
var_dump(ini_get("url_rewriter.hosts"), ini_get("session.use_only_cookies"));
ob_start();
output_add_rewrite_var("name", "value");
?>
<form action="" method="get"> </form>
<form action="./foo.php" method="get"></form>
<a href=""> </a>
<a href="./foo.php"> </a>
<?php
ini_set("url_rewriter.tags", "a=href,form=");
output_add_rewrite_var("x", "y");
?>
<a href="./foo.php?a=1"> </a>
<a href="//php.net/foo.php"> </a>
<form action="bad://php.net/x" method="get"></form>
</form>
</form>
</body>
<form action="./bar.php" method="get"></form>
</body>
<?php
ob_end_flush();

<?php
var_dump(connection_aborted(), connection_status());
var_dump(ignore_user_abort());
var_dump(ignore_user_abort(true), ini_get("ignore_user_abort"));
var_dump(ignore_user_abort(false), ini_get("ignore_user_abort"));

<?php
ini_set('session.gc_probability', '0');

ob_start();

class MySessionHandler extends SessionHandler
{
    public function destroy(string $id): bool
    {
        session_destroy();
        return true;
    }
}

session_set_save_handler(new MySessionHandler(), true);
session_start();

var_dump(session_regenerate_id(true));
var_dump(session_status() === PHP_SESSION_NONE);

?>

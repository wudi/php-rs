<?php
ini_set('session.gc_probability', '0');

ob_start();

class MySessionHandler implements SessionHandlerInterface
{
    private bool $destroyed = false;

    public function open(string $path, string $name): bool
    {
        return true;
    }

    public function close(): bool
    {
        if (!$this->destroyed) {
            $this->destroyed = true;
            session_destroy();
        }
        return true;
    }

    public function read(string $id): string|false
    {
        return '';
    }

    public function write(string $id, string $data): bool
    {
        return true;
    }

    public function destroy(string $id): bool
    {
        return true;
    }

    public function gc(int $max_lifetime): int|false
    {
        return 0;
    }
}

session_set_save_handler(new MySessionHandler(), true);
session_start();

var_dump(session_regenerate_id(false));
var_dump(session_status() === PHP_SESSION_NONE);

?>

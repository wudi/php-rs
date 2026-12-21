<?php
const ROOT = '/app';

function password(): string
{
    return trim(file_get_contents('/keys/password'));
}

function database(): PDO
{
    return new PDO('mysql:host=mysql;dbname=showcase;charset=utf8mb4', 'showcase', password(), [
        PDO::ATTR_ERRMODE => PDO::ERRMODE_EXCEPTION,
    ]);
}

function cacheStore(): Redis
{
    $store = new Redis();
    $store->connect('redis', 6379, 2);
    return $store;
}

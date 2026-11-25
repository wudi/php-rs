<?php
// Dependency spelling and ordering belong to the module entry, even for a
// module whose Rust implementation is split across several files.
foreach (get_loaded_extensions() as $name) {
    echo $name, "\n";
    var_dump((new ReflectionExtension($name))->getDependencies());
}

// Registration numbers differ from the order get_loaded_extensions reports.
foreach (['openssl', 'libxml', 'lexbor', 'dom', 'uri', 'json', 'SPL', 'session', 'exif'] as $name) {
    preg_match('/extension #(\d+) /', (string) new ReflectionExtension($name), $match);
    echo $name, ':', $match[1], "\n";
}

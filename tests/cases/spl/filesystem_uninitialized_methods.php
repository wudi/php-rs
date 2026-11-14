<?php
class FileWithoutParent extends SplFileObject {
    public function __construct() {}
    public function marker() { echo "file marker\n"; }
}
class GlobWithoutParent extends GlobIterator {
    public function __construct() {}
    public function marker() { echo "glob marker\n"; }
}
foreach ([new FileWithoutParent(), new GlobWithoutParent(), new SplFileObject(__FILE__)] as $object) {
    foreach (['getPathname', 'marker'] as $method) {
        try {
            $object->$method();
        } catch (Throwable $error) {
            echo get_class($error), ': ', $error->getMessage(), "\n";
        }
    }
}

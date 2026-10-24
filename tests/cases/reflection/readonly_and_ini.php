<?php
// `_reflection_write_property`: `name`/`class` are read-only on every
// Reflection* object (but a ReflectionExtension is not one of them).
foreach ([new ReflectionMethod('Exception', 'getMessage'), new ReflectionClass('stdClass'),
          new ReflectionProperty('stdClass', 'x') ?: null] as $r) {
    if (!$r) {
        continue;
    }
    foreach (['name', 'class'] as $prop) {
        try {
            $r->$prop = 'x';
        } catch (ReflectionException $e) {
            echo $e->getMessage(), "\n";
        }
    }
}
// getINIEntries reports an explicitly set directive even when its C default is NULL
var_dump((new ReflectionExtension('standard'))->getINIEntries()['user_agent']);
var_dump((new ReflectionExtension('core'))->getINIEntries()['open_basedir']);
var_dump((new ReflectionExtension('standard'))->getINIEntries()['error_log']);
ini_set('user_agent', 'php');
var_dump((new ReflectionExtension('standard'))->getINIEntries()['user_agent']);

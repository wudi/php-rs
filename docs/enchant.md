# Use Enchant with php-rs

The built-in Enchant extension targets PHP 8.5 `ext/enchant`. It binds the
system `enchant-2` library and exposes `EnchantBroker`, `EnchantDictionary`,
and the procedural spell-checking API.

## Enable the extension

Install Enchant development files so `pkg-config enchant-2` succeeds, then
build `php-cli` with the `ext-enchant` Cargo feature:

```sh
cargo build --release --locked -p php-cli --features ext-enchant
export PATH="$PWD/target/release:$PATH"
php-rs -n --ri enchant
```

The module is omitted from WASI builds.

## Check spelling

Personal word-list dictionaries avoid depending on a host language pack:

```php
<?php
$pwl = sys_get_temp_dir() . "/words.pwl";
file_put_contents($pwl, "hello\nworld\n");

$broker = enchant_broker_init();
$dict = enchant_broker_request_pwl_dict($broker, $pwl);
var_dump(enchant_dict_check($dict, "hello"));
var_dump(enchant_dict_check($dict, "helo"));
enchant_dict_add_to_session($dict, "php-rs");
```

Language dictionaries use the providers installed for `enchant-2`
(`enchant_broker_list_dicts()`). `enchant_dict_add()` writes the provider's
personal list; point `HOME` or the XDG directories at a temporary tree
when you do not want to change the user profile.

`enchant_broker_free()` and `enchant_broker_free_dict()` still work and
are deprecated, matching PHP 8. Brokers and dictionaries are otherwise
released when the objects are destroyed. A broker cannot be freed while
dictionaries requested from it are still open.

## Known differences

- `enchant_broker_set_dict_path()` and `enchant_broker_get_dict_path()`
  return `null` on libenchant 2, matching a PHP build against enchant-2.
- Provider order and dictionary tags follow the installed enchant
  backends. Tests should not assume a particular language pack.
- Exact suggestion lists depend on the active provider and can differ
  across machines even when both sides load enchant-2.
- Calls into enchant take a process-wide lock so FPM worker threads do
  not enter the C library concurrently.
- `enchant_broker_request_pwl_dict()` resolves relative paths against the
  VM working directory and, under the php-rs sandbox, requires write
  access to the word list and its sibling `.exc` file.

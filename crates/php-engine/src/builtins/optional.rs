// Manifest of the opt-in extensions.
//
// One entry declares a module and registers its definitions. The matching
// Cargo feature lives in `crates/php-engine/Cargo.toml` and is forwarded by
// `crates/php-cli/Cargo.toml`. Entries are listed in module enumeration order.

// Declares each module and the `with_optional_extensions!` macro that
// appends the enabled definitions to the bundled table.
macro_rules! optional_extensions {
    (($d:tt) $($cfg:meta => $vis:vis $module:ident [$($def_cfg:meta => $def:ident),+ $(,)?];)*) => {
        $(
            #[cfg($cfg)]
            $vis mod $module;
        )*

        macro_rules! with_optional_extensions {
            ($dmark:ident, [$d($dbundled:tt)*]) => {{
                // Gated by the manifest so no second feature list is needed.
                #[cfg(any($(any($(all($cfg, $def_cfg)),+)),*))]
                const fn $dmark(mut definition: ExtensionDefinition) -> ExtensionDefinition {
                    definition.in_tree = true;
                    definition
                }
                &[
                    $d($dbundled)*
                    $($(
                        #[cfg(all($cfg, $def_cfg))]
                        $dmark(super::$module::$def),
                    )+)*
                ]
            }};
        }
    };
}

# Progress notes for Zend/tests fixes

## Baseline (master a3ade45)
- Measurement: `passed 3510, failed 1159, skipped 120, stale 542` (scripts/phpt.py -j 12 -t 60)
- Differential tests: `passed 532, failed 0, skipped 0` (tests/run.sh)
- Unit tests: 104 passed, 1 ignored (cargo test)

## Fix 1: Readonly property and asymmetric visibility modification semantics
- Root cause:
  - PHP 8.4 asymmetric visibility and readonly properties require precise error formatting:
    `Cannot {operation} {visibility} property {decl}::${prop} from {scope}`
    where visibility is `protected(set) readonly` for public readonly properties, `private(set)`, or `protected(set)`.
  - Indirect modification (`$obj->prop[] = ...`, `$obj->prop['k'] = ...`, `$ref = &$obj->prop`) of readonly or restricted-set properties must throw `Cannot indirectly modify readonly property` or `Cannot indirectly modify {visibility} property ... from {scope}` unless the property currently holds an object (in which case a temporary copy is returned matching Zend).
  - Assigning a reference to a readonly property (`$obj->prop =& $var`) must be rejected with indirect modification error.
  - Iteration by reference over declared readonly properties (`foreach ($obj as &$prop)`) must throw `Cannot acquire reference to readonly property`.
  - In `__clone()` and `clone with`, readonly properties can be re-initialized at most once per slot via `SLOT_REINIT` (Zend's `IS_PROP_REINITABLE`).
  - `isset` on an uninitialized declared property without `SLOT_UNSET` must not invoke `__isset`.
- Files changed:
  - `crates/php-engine/src/object.rs`: add `SLOT_REINIT`.
  - `crates/php-engine/src/builtins/classes.rs`: set/clear `SLOT_REINIT` in `enter_clone`/`leave_clone`.
  - `crates/php-engine/src/vm/objects.rs`: update `check_write_visibility`, `has_set_access`, `asymmetric_visibility_error`, `property_location`, `unset_property`, `isset_property_scoped`.
  - `crates/php-engine/src/vm/paths.rs`: pass `FetchMode::Rw` for compound property assignment container.
  - `crates/php-engine/src/vm/iter.rs`: check readonly properties during by-ref object property iteration.
- Tests unblocked / fixed:
  - `readonly_props/array_append_initialization.phpt`
  - `readonly_props/by_ref_foreach.phpt`
  - `readonly_props/cache_slot.phpt`
  - `readonly_props/gh7942.phpt`
  - `readonly_props/initialization_scope.phpt`
  - `readonly_props/magic_get_set.phpt`
  - `readonly_props/readonly_clone_error1.phpt`
  - `readonly_props/readonly_clone_error4.phpt`
  - `readonly_props/readonly_clone_error5.phpt`
  - `readonly_props/readonly_clone_error7.phpt`
  - `readonly_props/readonly_clone_success1.phpt`
  - `readonly_props/readonly_clone_success2.phpt`
  - `readonly_props/readonly_modification.phpt`
  - `readonly_props/unset.phpt`
  - `readonly_props/variation.phpt`
  - `readonly_props/variation_nested.phpt`
  - `asymmetric_visibility/dim_add.phpt`
  - `asymmetric_visibility/nested_write.phpt`
  - `asymmetric_visibility/reference.phpt`
  - `asymmetric_visibility/reference_2.phpt`
  - `asymmetric_visibility/variation.phpt`
  - `asymmetric_visibility/variation_nested.phpt`
  - `asymmetric_visibility/__unset.phpt`
  - `asymmetric_visibility/bug001.phpt`
  - `enum/no-pass-properties-by-ref.phpt`
  - `enum/no-return-properties-by-ref.phpt`
  - `enum/no-write-properties-through-foreach-reference.phpt`
  - `enum/no-write-properties-through-references.phpt`
  - `property_hooks/gh16185_002.phpt`

## Fix 2: Dynamic class operand error message
- Root cause:
  - When a dynamic class name expression is not an object or string (such as `null`, `int`, etc.), Zend throws Error with message `Class name must be a valid object or a string` (in `zend_vm_def.h:3575` / `ZEND_FETCH_CLASS`), not `Cannot use value of type ... as class name`.
- Files changed:
  - `crates/php-engine/src/vm/calls.rs`: align dynamic class operand error message.
- Tests unblocked / fixed:
  - `dynamic_call/dynamic_call_004.phpt`
  - `nullsafe_operator/019.phpt`
  - `varSyntax/static_prop_on_int_expr_class.phpt`
  - `isset/bug80030.phpt`

## Fix 3: Suppress reference ampersand on recursive object dump
- Root cause:
  - In `var_dump_into`, recursive object detection for whether to suppress the `&` prefix checked `d.objects.contains(&o.as_ptr())` instead of `vm.ext.dump_objects.contains(&o.as_ptr())`. Since `var_dump_into` tracks active object frames in `vm.ext.dump_objects` (to survive userland `__debugInfo` reentrancy), `d.objects` was empty, causing `&*RECURSION*` to be output instead of `*RECURSION*`.
- Files changed:
  - `crates/php-engine/src/builtins/var.rs`: check `vm.ext.dump_objects` when checking recursive object references.
- Tests unblocked / fixed:
  - `bug35239.phpt`
  - `closures/closure_020.phpt`
  - `closures/closure_034.phpt`
  - `closures/closure_035.phpt`
  - `gc/bug72530.phpt`
  - `gc/gc_006.phpt`
  - `gc/gc_009.phpt`
  - `gc/gc_041.phpt`

## Fix 4: AST export of exit/die expressions
- Root cause:
  - In PHP 8.4+, `exit` and `die` are parsed as calls to fully-qualified `\exit()`. In AST export (`export_assert` / `zend_ast_export`), `exit` expressions must format as `\exit(...)` (or `\exit()` when parameterless) rather than `exit` or `exit(...)`.
- Files changed:
  - `crates/php-engine/src/compile/export.rs`: format `ExprKind::Exit` as `\exit(...)`.
- Tests unblocked / fixed:
  - `exit/ast_print_assert_die_const.phpt`
  - `exit/ast_print_assert_die_function.phpt`
  - `exit/ast_print_assert_exit_const.phpt`
  - `exit/ast_print_assert_exit_function.phpt`

## Fix 5: Float NAN coercion warnings across casts and settype
- Root cause:
  - In PHP 8.5+, coercing a `NAN` float value to other types (`bool`, `null`, `array`, `object`, `string`) emits `Warning: unexpected NAN value was coerced to {type}` (`zend_nan_coerced_to_type_warning` in `zend_operators.c`).
  - `(array)` and `(object)` casts on `NAN`, as well as `(null)` casts, were missing the diagnostic.
  - Scalar type check bool coercion was calling `truthy` instead of `is_true` and omitting the warning.
  - In `settype`, when converting a `NAN` float to `array` or `object`, the diagnostic must fire before array/object creation so that user error handlers modifying the referenced slot are properly reflected in the wrapped element (e.g. `array(1) { [0] => NULL }`), matching Zend `convert_scalar_to_array` / `convert_to_object`.
- Files changed:
  - `crates/php-engine/src/vm/ops.rs`: add NAN coercion warnings in `to_array_cast`, `to_object_cast`, and `cast(CAST_NULL)`.
  - `crates/php-engine/src/vm/typecheck.rs`: use `is_true` in `coerce_scalar` for `mask::BOOL`.
  - `crates/php-engine/src/builtins/var.rs`: emit NAN diagnostic and capture mutated reference values for array and object settype.
- Tests unblocked / fixed:
  - `type_coercion/nan_to_other.phpt`
  - `type_coercion/gh22112.phpt`
  - `type_coercion/settype/settype_array_nan_with_error_handler.phpt`
  - `type_coercion/settype/settype_array_nan_with_error_handler2.phpt`
  - `type_coercion/settype/settype_bool_nan_with_error_handler.phpt`
  - `type_coercion/settype/settype_bool_nan_with_error_handler2.phpt`
  - `type_coercion/settype/settype_bool_nan_with_error_handler3.phpt`
  - `type_coercion/settype/settype_null_nan_with_error_handler.phpt`
  - `type_coercion/settype/settype_null_nan_with_error_handler2.phpt`
  - `type_coercion/settype/settype_null_nan_with_error_handler3.phpt`
  - `type_coercion/settype/settype_object_nan_with_error_handler.phpt`
  - `type_coercion/settype/settype_object_nan_with_error_handler2.phpt`
  - `type_coercion/settype/settype_string_nan_with_error_handler.phpt`
  - `type_coercion/settype/settype_string_nan_with_error_handler2.phpt`
  - `type_coercion/settype/settype_string_nan_with_error_handler3.phpt`

## Fix 6: Compound assignment and inc/dec through typed property references
- Root cause:
  - When assigning through a reference bound to typed properties (e.g. `$_ = &$a->foo; $_ .= "1"` or `$a->_ = &$a->foo; $a->_ += 1`), `compound_assign_slot` and inc/dec operators unwrapped the reference (`follow()`), operating directly on the inner value and bypassing `assign_to_typed_ref`.
  - When an integer typed reference is incremented or decremented past `PHP_INT_MAX` or `PHP_INT_MIN`, Zend raises `Cannot {increment|decrement} a reference held by property {class}::${prop} of type {type} past its {maximal|minimal} value` (`zend_throw_incdec_ref_error` in `zend_execute.c`), rather than overflowing into a float.
  - Anonymous class names in diagnostic error messages must be truncated at the first NUL byte (`decl.name.c_str()`) matching Zend `%s` printf formatting, avoiding raw `\0file:line` tails.
- Files changed:
  - `crates/php-engine/src/vm/paths.rs`: pass `keep` to `compound_assign_slot`, check for typed references in compound assignments and `op_incdec_var` / `op_incdec_dim`.
  - `crates/php-engine/src/vm/objects.rs`: validate typed references in `property_compound_assign` and `property_incdec`.
  - `crates/php-engine/src/vm/typecheck.rs`: implement `coerce_ref_incdec`, use `decl.name.c_str()` for anonymous class name formatting.
- Tests unblocked / fixed:
  - `type_declarations/typed_properties_044.phpt`
  - `type_declarations/typed_properties_062.phpt`
  - `type_declarations/typed_properties_063.phpt`
  - `type_declarations/typed_properties_064.phpt`
  - `type_declarations/typed_properties_065.phpt`
  - `type_declarations/typed_properties_097.phpt`
  - `type_declarations/union_types/incdec_prop.phpt`

## Fix 7: Anonymous class name formatting and private property unmangling
- Root cause:
  - Zend stores anonymous class names with an embedded NUL byte separating the display name from file location (`"class@anonymous\0/path/to/file.php:line$0"`). Error diagnostics in C use `%s` printf formatting, terminating at `\0` to print `"class@anonymous"`. Using `.to_string_lossy()` leaked the full filename tail into error messages.
  - Mangled private property names on anonymous classes have two NUL bytes (`\0class@anonymous\0file:line$0\0prop`), causing `unmangle()` to fail to split the property name.
- Files changed:
  - `crates/php-engine/src/vm/objects.rs`: update `unmangle` to parse past the second NUL byte in anonymous class mangled names; use `ce.name.c_str()` across object diagnostics.
  - `crates/php-engine/src/vm/paths.rs`: use `decl.name.c_str()` in static property reference access error.
  - `crates/php-engine/src/vm/iter.rs`: use `decl.name.c_str()` in property iteration reference errors.
- Tests unblocked / fixed:
  - `anon/012.phpt`
  - `type_declarations/typed_properties_002.phpt`
  - `type_declarations/typed_properties_003.phpt`
  - `type_declarations/typed_properties_004.phpt`
  - `type_declarations/typed_properties_005.phpt`

## Fix 8: Constant redefinition warning text
- Root cause:
  - In PHP 8.5+, `const` statement redefinitions emit `Warning: Constant %s already defined, this will be an error in PHP 9` (`zend_constants.c:547`). `execute.rs` was emitting `Constant %s already defined` without the `, this will be an error in PHP 9` suffix.
- Files changed:
  - `crates/php-engine/src/vm/execute.rs`: align constant redefinition warning text.
- Tests unblocked / fixed:
  - `attributes/constants/constant_redefined_addition.phpt`
  - `attributes/constants/constant_redefined_change.phpt`
  - `attributes/constants/constant_redefined_removal.phpt`
  - `bug29890.phpt`

## Fix 9: Anonymous class method and type display name formatting
- Root cause:
  - In Zend, `get_active_function_or_method_name()` concatenates raw `scope->name` with `"::"` and the method name. Because anonymous class names carry a NUL byte separating the display name from file path (`"class@anonymous\0file:line"`), C's `%s` printf formatting terminates at the NUL byte, resulting in `"class@anonymous"` for active method names in argument type errors.
  - Return type errors in Zend use `"%s%s%s(): Return value..."` with separate scope name, separator, and function name operands, preserving `"class@anonymous::method()"`.
  - Type declarations containing anonymous classes or `self`/`parent` in property type error messages use `zend_type_to_string` with `scope = NULL` (`t.to_string_plain()`), preserving declared `self` rather than resolving to the full class name.
  - Class names in function declarations (`zend_get_function_declaration`) and inheritance/scope error messages truncate at NUL byte via `.c_str()`.
- Files changed:
  - `crates/php-engine/src/types.rs`: truncate class names in resolved and plain type strings at NUL byte.
  - `crates/php-engine/src/builtins/signature.rs`: use `c_str()` in `zend_get_function_declaration`.
  - `crates/php-engine/src/vm/errors.rs`: implement `func_display_name` stopping at NUL for active method names and `func_full_display_name` for return errors; use `c_str()` in `__toString()` handler error.
  - `crates/php-engine/src/vm/typecheck.rs`: use `t.to_string_plain()` for property assign type error; use `func_full_display_name` for return type error.
  - `crates/php-engine/src/vm/calls.rs`: use `c_str()` in deprecated callable and constructor call errors.
  - `crates/php-engine/src/vm/classes.rs`: use `c_str()` in trait and method compatibility error diagnostics.
  - `crates/php-engine/src/vm/mod.rs`: use `c_str()` in destructor scope error diagnostic.
  - `crates/php-engine/src/vm/objects.rs`: use `c_str()` in method access error diagnostic.
- Tests unblocked / fixed:
  - `gh19304.phpt`
  - `object_types/return_type_in_class.phpt`
  - `object_types/return_type_inheritance_in_class.phpt`
  - `object_types/return_type_inheritance_in_interface.phpt`
  - `record_errors_001.phpt`
  - `type_declarations/union_types/anonymous_class.phpt`



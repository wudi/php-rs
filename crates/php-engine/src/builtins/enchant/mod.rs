//! PHP ext/enchant over the system enchant-2 library.
#![deny(unsafe_code)]

#[allow(unsafe_code)]
mod ffi;

use std::rc::Rc;

use crate::args::Arguments as CallArgs;
use crate::array::ZArray;
use crate::builtins::BuiltinClass;
use crate::builtins::classes::ObjectHandlers;
use crate::builtins::ext_kit::{self, str_arg};
use crate::class::ClassEntry;
use crate::extension::{
    ClassDefinition, ConstantDefinition, ConstantDeprecation, ConstantValue, ExtensionDefinition,
};
use crate::object::{Extra, NativeData, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use self::ffi::{Broker, Dict};

struct BrokerData {
    broker: Option<Rc<Broker>>,
}

impl NativeData for BrokerData {
    fn trace(&self, _visit: &mut dyn FnMut(&Zval)) {}
}

struct DictData {
    dict: Option<Dict>,
    broker: Option<Zval>,
}

impl NativeData for DictData {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        if let Some(broker) = &self.broker {
            visit(broker);
        }
    }
}

fn create_broker(_vm: &mut Vm, _class: &Rc<ClassEntry>) -> Extra {
    ext_kit::payload(BrokerData { broker: None })
}

fn create_dict(_vm: &mut Vm, _class: &Rc<ClassEntry>) -> Extra {
    ext_kit::payload(DictData {
        dict: None,
        broker: None,
    })
}

static BROKER_CLASS: BuiltinClass = BuiltinClass {
    no_clone: true,
    create: Some(create_broker),
    ..BuiltinClass::new("enchantbroker", &[])
};

static DICT_CLASS: BuiltinClass = BuiltinClass {
    no_clone: true,
    create: Some(create_dict),
    ..BuiltinClass::new("enchantdictionary", &[])
};

fn compare_identity(_vm: &mut Vm, a: &Zval, b: &Zval) -> Option<i32> {
    match (a, b) {
        (Zval::Obj(x), Zval::Obj(y)) => Some(if ZObj::ptr_eq(x, y) { 0 } else { 1 }),
        _ => None,
    }
}

static BROKER_HANDLERS: ObjectHandlers = ObjectHandlers {
    compare: Some(compare_identity),
    ..ObjectHandlers::NONE
};

static DICT_HANDLERS: ObjectHandlers = ObjectHandlers {
    compare: Some(compare_identity),
    ..ObjectHandlers::NONE
};

const CLASSES: &[ClassDefinition] = &[
    ClassDefinition {
        name: "EnchantBroker",
        declaration: "/** @strict-properties\n * @not-serializable\n */\nfinal class EnchantBroker {}",
        handlers: &BROKER_CLASS,
        clone: None,
    },
    ClassDefinition {
        name: "EnchantDictionary",
        declaration: "/** @strict-properties\n * @not-serializable\n */\nfinal class EnchantDictionary {}",
        handlers: &DICT_CLASS,
        clone: None,
    },
];

const CONSTANTS: &[ConstantDefinition] = &[
    ConstantDefinition {
        name: "ENCHANT_MYSPELL",
        value: ConstantValue::Integer(1),
    },
    ConstantDefinition {
        name: "ENCHANT_ISPELL",
        value: ConstantValue::Integer(2),
    },
    ConstantDefinition {
        name: "LIBENCHANT_VERSION",
        value: ConstantValue::ComputedBytes(ffi::version_static),
    },
];

const DEPRECATED: &[ConstantDeprecation] = &[
    ConstantDeprecation {
        name: "ENCHANT_MYSPELL",
        since: "8.0",
        message: "as enchant_broker_get_dict_path() and enchant_broker_set_dict_path() are deprecated",
    },
    ConstantDeprecation {
        name: "ENCHANT_ISPELL",
        since: "8.0",
        message: "as enchant_broker_get_dict_path() and enchant_broker_set_dict_path() are deprecated",
    },
];

const FUNCTIONS: &[crate::extension::FunctionDefinition] = ext_functions! {
    enchant_broker_init "(): EnchantBroker|false",
    "#[\\Deprecated(since: '8.0', message: 'as EnchantBroker objects are freed automatically')]"
        enchant_broker_free "(EnchantBroker $broker): bool",
    enchant_broker_get_error "(EnchantBroker $broker): string|false",
    "#[\\Deprecated(since: '8.0')]"
        enchant_broker_set_dict_path "(EnchantBroker $broker, int $type, string $path): bool",
    "#[\\Deprecated(since: '8.0')]"
        enchant_broker_get_dict_path "(EnchantBroker $broker, int $type): string|false",
    enchant_broker_list_dicts "(EnchantBroker $broker): array",
    enchant_broker_request_dict "(EnchantBroker $broker, string $tag): EnchantDictionary|false",
    enchant_broker_request_pwl_dict "(EnchantBroker $broker, string $filename): EnchantDictionary|false",
    "#[\\Deprecated(since: '8.0', message: 'as EnchantDictionary objects are freed automatically')]"
        enchant_broker_free_dict "(EnchantDictionary $dictionary): bool",
    enchant_broker_dict_exists "(EnchantBroker $broker, string $tag): bool",
    enchant_broker_set_ordering "(EnchantBroker $broker, string $tag, string $ordering): bool",
    enchant_broker_describe "(EnchantBroker $broker): array",
    enchant_dict_quick_check "(EnchantDictionary $dictionary, string $word, &$suggestions = null): bool",
    enchant_dict_check "(EnchantDictionary $dictionary, string $word): bool",
    enchant_dict_suggest "(EnchantDictionary $dictionary, string $word): array",
    enchant_dict_add "(EnchantDictionary $dictionary, string $word): void",
    enchant_dict_remove "(EnchantDictionary $dictionary, string $word): void",
    "#[\\Deprecated(since: '8.0', message: 'use enchant_dict_add() instead')]"
        enchant_dict_add_to_personal "(EnchantDictionary $dictionary, string $word): void" => enchant_dict_add,
    enchant_dict_add_to_session "(EnchantDictionary $dictionary, string $word): void",
    enchant_dict_remove_from_session "(EnchantDictionary $dictionary, string $word): void",
    enchant_dict_is_added "(EnchantDictionary $dictionary, string $word): bool",
    "#[\\Deprecated(since: '8.0', message: 'use enchant_dict_is_added() instead')]"
        enchant_dict_is_in_session "(EnchantDictionary $dictionary, string $word): bool" => enchant_dict_is_added,
    enchant_dict_store_replacement "(EnchantDictionary $dictionary, string $misspelled, string $correct): void",
    enchant_dict_get_error "(EnchantDictionary $dictionary): string|false",
    enchant_dict_describe "(EnchantDictionary $dictionary): array",
};

fn phpinfo(_vm: &Vm, _def: &ExtensionDefinition) -> crate::extension::InfoRows {
    let mut rows = ext_kit::info_rows(&[
        ("enchant support", "enabled"),
        (
            "Libenchant Version",
            &String::from_utf8_lossy(ffi::version_static()),
        ),
    ]);
    if let Some(broker) = Broker::init() {
        for provider in broker.describe() {
            rows.push((
                "provider",
                format!(
                    "{} {} {}",
                    String::from_utf8_lossy(&provider.name),
                    String::from_utf8_lossy(&provider.desc),
                    String::from_utf8_lossy(&provider.file)
                ),
            ));
        }
    }
    rows
}

static CLASS_OBJECT_HANDLERS: &[(&BuiltinClass, &ObjectHandlers)] = &[
    (&BROKER_CLASS, &BROKER_HANDLERS),
    (&DICT_CLASS, &DICT_HANDLERS),
];

pub(super) const DEFINITION: ExtensionDefinition = ExtensionDefinition::new("enchant")
    .with_info(phpinfo)
    .with_version(|| crate::builtins::constants::PHP_VERSION)
    .with_constants(CONSTANTS)
    .with_deprecated_constants(DEPRECATED)
    .with_classes(CLASSES)
    .with_functions(FUNCTIONS)
    .with_object_handlers(CLASS_OBJECT_HANDLERS);

fn live_broker(vm: &mut Vm, args: &CallArgs) -> Option<(ZObj, Rc<Broker>)> {
    let obj = ext_kit::obj_arg(args, 0)?;
    match obj.native(|b: &mut BrokerData| b.broker.clone()).flatten() {
        Some(broker) => Some((obj, broker)),
        None => {
            vm.throw_error(
                "ValueError",
                "Invalid or uninitialized EnchantBroker object",
            );
            None
        }
    }
}

fn live_dict(vm: &mut Vm, args: &CallArgs) -> Option<ZObj> {
    let obj = ext_kit::obj_arg(args, 0)?;
    let live = obj
        .native(|d: &mut DictData| d.dict.is_some())
        .unwrap_or(false);
    if live {
        Some(obj)
    } else {
        vm.throw_error(
            "ValueError",
            "Invalid or uninitialized EnchantDictionary object",
        );
        None
    }
}

fn with_dict<R>(obj: &ZObj, f: impl FnOnce(&Dict) -> R) -> Option<R> {
    obj.native(|d: &mut DictData| d.dict.as_ref().map(f))
        .flatten()
}

fn reject_empty(vm: &mut Vm, i: usize, bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        vm.arg_value_error(i + 1, "must not be empty");
        true
    } else {
        false
    }
}

fn new_object(vm: &mut Vm, class: &[u8]) -> Option<ZObj> {
    let ce = vm.find_class(class)?;
    Some(vm.instantiate_raw(&ce))
}

fn attach_dict(vm: &mut Vm, broker_obj: ZObj, dict: Dict) -> Zval {
    let Some(obj) = new_object(vm, b"EnchantDictionary") else {
        return Zval::Bool(false);
    };
    let _ = obj.native(|d: &mut DictData| {
        d.dict = Some(dict);
        d.broker = Some(Zval::Obj(broker_obj));
    });
    Zval::Obj(obj)
}

fn info_row(info: &ffi::Info, keys: [&str; 4]) -> Zval {
    let mut row = ZArray::new();
    ext_kit::put(&mut row, keys[0], Zval::Str(ZStr::new(info.lang.clone())));
    ext_kit::put(&mut row, keys[1], Zval::Str(ZStr::new(info.name.clone())));
    ext_kit::put(&mut row, keys[2], Zval::Str(ZStr::new(info.desc.clone())));
    ext_kit::put(&mut row, keys[3], Zval::Str(ZStr::new(info.file.clone())));
    Zval::arr(row)
}

fn enchant_broker_init(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(broker) = Broker::init() else {
        return Zval::Bool(false);
    };
    let Some(obj) = new_object(vm, b"EnchantBroker") else {
        return Zval::Bool(false);
    };
    let _ = obj.native(|b: &mut BrokerData| {
        b.broker = Some(broker);
    });
    Zval::Obj(obj)
}

fn enchant_broker_free(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((obj, broker)) = live_broker(vm, args) else {
        return Zval::Null;
    };
    if broker.open_dicts() > 0 {
        return ext_kit::throw(
            vm,
            "Error",
            "Cannot free EnchantBroker object with open EnchantDictionary objects",
        );
    }
    let _ = obj.native(|b: &mut BrokerData| {
        b.broker = None;
    });
    Zval::Bool(true)
}

fn enchant_broker_get_error(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_, broker)) = live_broker(vm, args) else {
        return Zval::Null;
    };
    ext_kit::or_false(broker.get_error().map(ZStr::new))
}

fn enchant_broker_set_dict_path(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if !ext_kit::check_path(vm, 2, str_arg(args, 2).as_bytes()) {
        return Zval::Null;
    }
    Zval::Null
}

fn enchant_broker_get_dict_path(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Null
}

fn enchant_broker_list_dicts(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_, broker)) = live_broker(vm, args) else {
        return Zval::Null;
    };
    ext_kit::list(broker.list_dicts().iter().map(|info| {
        info_row(
            info,
            [
                "lang_tag",
                "provider_name",
                "provider_desc",
                "provider_file",
            ],
        )
    }))
}

fn enchant_broker_request_dict(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let tag = str_arg(args, 1);
    if !ext_kit::check_path(vm, 1, tag.as_bytes()) {
        return Zval::Null;
    }
    let Some((broker_obj, broker)) = live_broker(vm, args) else {
        return Zval::Null;
    };
    if reject_empty(vm, 1, tag.as_bytes()) {
        return Zval::Null;
    }
    match broker.request_dict(tag.as_bytes()) {
        Some(dict) => attach_dict(vm, broker_obj, dict),
        None => Zval::Bool(false),
    }
}

fn enchant_broker_request_pwl_dict(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let filename = str_arg(args, 1);
    if !ext_kit::check_path(vm, 1, filename.as_bytes()) {
        return Zval::Null;
    }
    if crate::builtins::fs::check_open_basedir(vm, filename.as_bytes()) {
        return Zval::Bool(false);
    }
    let abs = crate::builtins::fs::expand_filepath(vm, filename.as_bytes(), None)
        .unwrap_or_else(|| crate::builtins::fs::abs_path(vm, filename.as_bytes()));
    if !crate::sandbox::check_fs(vm, &abs, true) {
        return Zval::Bool(false);
    }
    let mut exc = abs.clone();
    exc.extend_from_slice(b".exc");
    if !crate::sandbox::check_fs(vm, &exc, true) {
        return Zval::Bool(false);
    }
    let Some((broker_obj, broker)) = live_broker(vm, args) else {
        return Zval::Null;
    };
    match broker.request_pwl_dict(&abs) {
        Some(dict) => attach_dict(vm, broker_obj, dict),
        None => Zval::Bool(false),
    }
}

fn enchant_broker_free_dict(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = live_dict(vm, args) else {
        return Zval::Null;
    };
    let _ = obj.native(|d: &mut DictData| {
        d.dict = None;
        d.broker = None;
    });
    Zval::Bool(true)
}

fn enchant_broker_dict_exists(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let tag = str_arg(args, 1);
    if !ext_kit::check_path(vm, 1, tag.as_bytes()) {
        return Zval::Null;
    }
    let Some((_, broker)) = live_broker(vm, args) else {
        return Zval::Null;
    };
    if reject_empty(vm, 1, tag.as_bytes()) {
        return Zval::Null;
    }
    Zval::Bool(broker.dict_exists(tag.as_bytes()))
}

fn enchant_broker_set_ordering(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let tag = str_arg(args, 1);
    let ordering = str_arg(args, 2);
    if !ext_kit::check_path(vm, 1, tag.as_bytes())
        || !ext_kit::check_path(vm, 2, ordering.as_bytes())
    {
        return Zval::Null;
    }
    let Some((_, broker)) = live_broker(vm, args) else {
        return Zval::Null;
    };
    if reject_empty(vm, 1, tag.as_bytes()) || reject_empty(vm, 2, ordering.as_bytes()) {
        return Zval::Null;
    }
    broker.set_ordering(tag.as_bytes(), ordering.as_bytes());
    Zval::Bool(true)
}

fn enchant_broker_describe(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some((_, broker)) = live_broker(vm, args) else {
        return Zval::Null;
    };
    ext_kit::list(broker.describe().iter().map(|info| {
        let mut row = ZArray::new();
        ext_kit::put(&mut row, "name", Zval::Str(ZStr::new(info.name.clone())));
        ext_kit::put(&mut row, "desc", Zval::Str(ZStr::new(info.desc.clone())));
        ext_kit::put(&mut row, "file", Zval::Str(ZStr::new(info.file.clone())));
        Zval::arr(row)
    }))
}

fn word_arg(vm: &mut Vm, args: &CallArgs, i: usize) -> Option<ZStr> {
    let word = str_arg(args, i);
    ext_kit::check_path(vm, i, word.as_bytes()).then_some(word)
}

fn dict_word_op(vm: &mut Vm, args: &CallArgs, f: impl FnOnce(&Dict, &[u8]) -> Zval) -> Zval {
    let Some(word) = word_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let Some(obj) = live_dict(vm, args) else {
        return Zval::Null;
    };
    with_dict(&obj, |dict| f(dict, word.as_bytes())).unwrap_or(Zval::Null)
}

fn enchant_dict_quick_check(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(word) = word_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    let suggestions_passed = nargs >= 3;
    if suggestions_passed && !ext_kit::assign_ref_arg(vm, args, 2, Zval::arr(ZArray::new())) {
        return Zval::Null;
    }
    let Some(obj) = live_dict(vm, args) else {
        return Zval::Null;
    };
    let misspelled = with_dict(&obj, |dict| dict.check(word.as_bytes()) > 0).unwrap_or(false);
    if !misspelled {
        return Zval::Bool(true);
    }
    if suggestions_passed {
        let suggs = with_dict(&obj, |dict| dict.suggest(word.as_bytes())).unwrap_or_default();
        let value = ext_kit::list(suggs.into_iter().map(ZStr::new));
        if !ext_kit::assign_ref_arg(vm, args, 2, value) {
            return Zval::Null;
        }
    }
    Zval::Bool(false)
}

fn enchant_dict_check(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    dict_word_op(vm, args, |dict, word| Zval::Bool(dict.check(word) == 0))
}

fn enchant_dict_suggest(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    dict_word_op(vm, args, |dict, word| {
        ext_kit::list(dict.suggest(word).into_iter().map(ZStr::new))
    })
}

fn enchant_dict_add(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    dict_word_op(vm, args, |dict, word| {
        dict.add(word);
        Zval::Null
    })
}

fn enchant_dict_remove(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    dict_word_op(vm, args, |dict, word| {
        dict.remove(word);
        Zval::Null
    })
}

fn enchant_dict_add_to_session(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    dict_word_op(vm, args, |dict, word| {
        dict.add_to_session(word);
        Zval::Null
    })
}

fn enchant_dict_remove_from_session(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    dict_word_op(vm, args, |dict, word| {
        dict.remove_from_session(word);
        Zval::Null
    })
}

fn enchant_dict_is_added(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    dict_word_op(vm, args, |dict, word| Zval::Bool(dict.is_added(word)))
}

fn enchant_dict_store_replacement(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mis = str_arg(args, 1);
    let cor = str_arg(args, 2);
    if !ext_kit::check_path(vm, 1, mis.as_bytes()) || !ext_kit::check_path(vm, 2, cor.as_bytes()) {
        return Zval::Null;
    }
    let Some(obj) = live_dict(vm, args) else {
        return Zval::Null;
    };
    with_dict(&obj, |dict| {
        dict.store_replacement(mis.as_bytes(), cor.as_bytes());
    });
    Zval::Null
}

fn enchant_dict_get_error(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = live_dict(vm, args) else {
        return Zval::Null;
    };
    ext_kit::or_false(
        with_dict(&obj, |dict| dict.get_error())
            .flatten()
            .map(ZStr::new),
    )
}

fn enchant_dict_describe(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = live_dict(vm, args) else {
        return Zval::Null;
    };
    with_dict(&obj, |dict| {
        info_row(&dict.describe(), ["lang", "name", "desc", "file"])
    })
    .unwrap_or(Zval::Null)
}

use std::cell::{OnceCell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use php_engine::{
    Vm,
    array::{Key, ZArray},
    zval::Zval,
};
use serde_json::Value;

use super::{
    Result,
    config::Effective,
    lockfile::{self, Json},
    root_package,
    update::read_optional,
    version,
};

thread_local! {
    static CURRENT: RefCell<Option<Rc<Context>>> = const { RefCell::new(None) };
}

pub(super) struct Context {
    root: PathBuf,
    manifest_path: PathBuf,
    manifest: Value,
    config: OnceCell<Effective>,
    package: OnceCell<Json>,
    lock: RefCell<Option<Option<Json>>>,
}

impl Context {
    pub(super) fn new(root: PathBuf, manifest_path: PathBuf, manifest: Value) -> Self {
        Self {
            root,
            manifest_path,
            manifest,
            config: OnceCell::new(),
            package: OnceCell::new(),
            lock: RefCell::new(None),
        }
    }

    fn config(&self) -> Result<&Effective> {
        if let Some(config) = self.config.get() {
            return Ok(config);
        }
        let config = Effective::for_project(&self.root, &self.manifest_path)?;
        Ok(self.config.get_or_init(|| config))
    }

    fn package(&self) -> Result<Json> {
        if let Some(package) = self.package.get() {
            return Ok(package.clone());
        }
        let enriched = root_package::enrich(&self.root, &self.manifest, None);
        let mut package: Json = match read_optional(&self.manifest_path)? {
            Some(bytes) => serde_json::from_slice(&bytes)?,
            None => serde_json::from_value((*enriched).clone())?,
        };
        let Json::Object(fields) = &mut package else {
            return Err("the Composer manifest must be an object".into());
        };
        for key in ["version", "source", "dist"] {
            if let Some(value) = enriched.get(key) {
                fields.insert(key.into(), serde_json::from_value(value.clone())?);
            }
        }
        let _ = self.package.set(package.clone());
        Ok(package)
    }

    pub(super) fn begin_callback(&self) {
        self.lock.replace(None);
    }

    fn lock(&self, operation: &str, key: &str) -> Result<Json> {
        let mut snapshot = self.lock.borrow_mut();
        if snapshot.is_none() {
            let enabled = !matches!(
                self.config()?.callback_value("get", "lock", false)?,
                Json::Bool(false)
            );
            let path = lockfile::path_for_manifest(&self.manifest_path);
            let bytes = if enabled { read_optional(&path)? } else { None };
            *snapshot = Some(
                bytes
                    .map(|bytes| serde_json::from_slice(&bytes))
                    .transpose()?,
            );
        }
        let Some(lock) = snapshot.as_ref().and_then(Option::as_ref) else {
            return Ok(match operation {
                "exists" | "locked" | "fresh" => Json::Bool(false),
                _ => Json::Null,
            });
        };
        match operation {
            "exists" => Ok(Json::Bool(true)),
            "data" => Ok(lock.clone()),
            "field" => Ok(lock.get(key).cloned().unwrap_or(Json::Null)),
            "locked" => Ok(Json::Bool(
                lock.get("packages")
                    .is_some_and(|data| !matches!(data, Json::Null)),
            )),
            "fresh" => {
                let Some(source) = read_optional(&self.manifest_path)? else {
                    return Ok(Json::Bool(false));
                };
                let lock = serde_json::to_value(lock)?;
                Ok(Json::Bool(lockfile::is_fresh(&source, &lock)?))
            }
            _ => Err(format!("unknown Composer lock operation {operation}").into()),
        }
    }
}

pub(super) fn with_context<T>(context: &Rc<Context>, run: impl FnOnce() -> T) -> T {
    struct Restore(Option<Rc<Context>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CURRENT.set(self.0.take());
        }
    }
    let _restore = Restore(CURRENT.replace(Some(Rc::clone(context))));
    run()
}

pub(super) fn register(vm: &mut Vm) {
    vm.builtin_fns
        .insert(b"phprs_composer_query".as_slice().into(), query);
}

fn query(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let argument = |index| match args.get(index) {
        Some(Zval::Str(value)) => std::str::from_utf8(value.as_ref()).unwrap_or_default(),
        _ => "",
    };
    let service = argument(0);
    let operation = argument(1);
    let key = argument(2);
    let relative = matches!(args.get(3), Some(Zval::Bool(true)));
    let context = CURRENT.with(|current| current.borrow().clone());
    let result = (|| {
        let context = context.ok_or("no active Composer callback context")?;
        match service {
            "project" => context.package(),
            "config" => context.config()?.callback_value(operation, key, relative),
            "lock" => context.lock(operation, key),
            "version" => Ok(version::normalize(operation).map_or(Json::Null, Json::Text)),
            _ => Err(format!("unknown Composer service {service}").into()),
        }
    })();
    match result {
        Ok(value) => into_php(value),
        Err(error) => {
            vm.throw_error("RuntimeException", error.to_string());
            Zval::Null
        }
    }
}

fn into_php(value: Json) -> Zval {
    match value {
        Json::Null => Zval::Null,
        Json::Bool(value) => Zval::Bool(value),
        Json::Integer(value) => Zval::Long(value),
        Json::Unsigned(value) => {
            i64::try_from(value).map_or(Zval::Double(value as f64), Zval::Long)
        }
        Json::Float(value) => Zval::Double(value),
        Json::Text(value) => Zval::from(value),
        Json::Object(values) => Zval::arr(
            values
                .into_iter()
                .map(|(key, value)| (Key::from(key.as_str()), into_php(value)))
                .collect(),
        ),
        Json::List(values) => {
            let mut array = ZArray::new();
            for value in values {
                array.push(into_php(value));
            }
            Zval::arr(array)
        }
    }
}

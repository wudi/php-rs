use php_engine::args::Arguments as CallArgs;
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::env;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use curl::easy::{Easy, List};
use php_engine::{
    Vm,
    array::{Key, ZArray},
    zval::Zval,
};
use serde_json::Value;
use url::Url;

use super::{
    Result,
    auth::Auth,
    config::Effective,
    constraint::Constraint,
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
    auth_overrides: RefCell<HashMap<String, (String, Option<String>)>>,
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
            auth_overrides: RefCell::new(HashMap::new()),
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

    fn http_transfer(&self, operation: &str, payload: &str) -> Result<Json> {
        let request_data: Value = serde_json::from_str(payload)?;
        let url_str = request_data["url"]
            .as_str()
            .filter(|u| !u.is_empty())
            .ok_or("HTTP request URL must not be empty")?;
        let secure_http = !matches!(
            self.config()?.callback_value("get", "secure-http", false)?,
            Json::Bool(false)
        );
        let offline = env::var_os("COMPOSER_DISABLE_NETWORK")
            .is_some_and(|value| !value.is_empty() && value != "0");
        if !(url_str.starts_with("https://")
            || (!secure_http && url_str.starts_with("http://"))
            || url_str.starts_with("file://"))
        {
            return Err(format!("Download of {url_str} blocked by secure-http policy").into());
        }
        if offline && !url_str.starts_with("file://") {
            return Err(format!("Network disabled, request canceled: {url_str}").into());
        }
        let auth = Auth::load(&self.root, &self.manifest)?;
        let mut easy = Easy::new();
        easy.connect_timeout(Duration::from_secs(15))?;
        easy.timeout(Duration::from_secs(120))?;
        easy.follow_location(true)?;
        easy.max_redirections(10)?;
        easy.useragent(concat!("php-rs/", env!("CARGO_PKG_VERSION")))?;
        let mut headers = List::new();
        if let Ok(parsed) = Url::parse(url_str) {
            auth.append(&parsed, &mut headers)?;
            if let Some(host) = parsed.host_str() {
                let overrides = self.auth_overrides.borrow();
                if let Some((user, pass)) = overrides.get(&host.to_ascii_lowercase()) {
                    use base64::Engine;
                    let creds = base64::engine::general_purpose::STANDARD
                        .encode(format!("{user}:{}", pass.as_deref().unwrap_or_default()));
                    headers.append(&format!("Authorization: Basic {creds}"))?;
                }
            }
        }
        if let Some(extra) = request_data
            .pointer("/options/http/header")
            .and_then(Value::as_array)
        {
            for h in extra.iter().filter_map(Value::as_str) {
                headers.append(h)?;
            }
        }
        easy.http_headers(headers)?;
        easy.url(url_str)?;

        let mut body = Vec::new();
        let mut response_headers = Vec::new();
        {
            let mut transfer = easy.transfer();
            transfer.header_function(|line| {
                if let Ok(text) = std::str::from_utf8(line) {
                    let trimmed = text.trim_end_matches(['\r', '\n']);
                    if !trimmed.is_empty() {
                        response_headers.push(Json::Text(trimmed.to_owned()));
                    }
                }
                true
            })?;
            transfer.write_function(|chunk| {
                body.extend_from_slice(chunk);
                Ok(chunk.len())
            })?;
            transfer.perform()?;
        }
        let status = easy.response_code()? as i64;
        if status >= 400 {
            return Err(
                format!("The \"{url_str}\" file could not be downloaded (HTTP {status})").into(),
            );
        }
        if operation == "copy" {
            let dest = request_data["copyTo"]
                .as_str()
                .ok_or("copy destination is required")?;
            let mut file = File::create(dest)?;
            file.write_all(&body)?;
        }
        let mut map = indexmap::IndexMap::new();
        map.insert("status".into(), Json::Integer(status));
        map.insert("headers".into(), Json::List(response_headers));
        map.insert(
            "body".into(),
            Json::Text(String::from_utf8_lossy(&body).into_owned()),
        );
        Ok(Json::Object(map))
    }

    fn constraint_op(&self, operation: &str, payload: &str) -> Result<Json> {
        let data: Value = serde_json::from_str(payload)?;
        match operation {
            "matches" => {
                let left = data["left"].as_str().unwrap_or_default();
                let right = data["right"].as_str().unwrap_or_default();
                let Some(a) = Constraint::parse(left) else {
                    return Ok(Json::Bool(false));
                };
                let Some(b) = Constraint::parse(right) else {
                    return Ok(Json::Bool(false));
                };
                Ok(Json::Bool(a.intersects(&b)))
            }
            "normalize" => {
                let ver = data["version"].as_str().unwrap_or_default();
                Ok(version::normalize(ver).map_or(Json::Null, Json::Text))
            }
            "display" => {
                let text = data["constraint"].as_str().unwrap_or_default();
                Ok(
                    Constraint::parse(text).map_or(Json::Text(text.to_owned()), |c| {
                        Json::Text(c.normalized_display())
                    }),
                )
            }
            "bounds" => {
                let text = data["constraint"].as_str().unwrap_or_default();
                let mut map = indexmap::IndexMap::new();
                if let Some(c) = Constraint::parse(text) {
                    let (low, high) = c.bounds();
                    if let Some((ver, inc)) = low {
                        let mut b = indexmap::IndexMap::new();
                        b.insert("version".into(), Json::Text(ver));
                        b.insert("inclusive".into(), Json::Bool(inc));
                        map.insert("lower".into(), Json::Object(b));
                    } else {
                        map.insert("lower".into(), Json::Null);
                    }
                    if let Some((ver, inc)) = high {
                        let mut b = indexmap::IndexMap::new();
                        b.insert("version".into(), Json::Text(ver));
                        b.insert("inclusive".into(), Json::Bool(inc));
                        map.insert("upper".into(), Json::Object(b));
                    } else {
                        map.insert("upper".into(), Json::Null);
                    }
                } else {
                    map.insert("lower".into(), Json::Null);
                    map.insert("upper".into(), Json::Null);
                }
                Ok(Json::Object(map))
            }
            _ => Err(format!("unknown Composer constraint operation {operation}").into()),
        }
    }

    fn set_auth(&self, payload: &str) -> Result<Json> {
        let data: Value = serde_json::from_str(payload)?;
        if let (Some(repo), Some(user)) = (data["repo"].as_str(), data["username"].as_str()) {
            let pass = data["password"].as_str().map(str::to_owned);
            self.auth_overrides
                .borrow_mut()
                .insert(repo.to_ascii_lowercase(), (user.to_owned(), pass));
        }
        Ok(Json::Null)
    }

    fn config_edit(&self, operation: &str, payload: &str) -> Result<Json> {
        let data: Value = serde_json::from_str(payload)?;
        let raw = read_optional(&self.manifest_path)?.unwrap_or_else(|| b"{}\n".to_vec());
        let mut doc: Json = serde_json::from_slice(&raw)?;
        let Json::Object(root) = &mut doc else {
            return Err("composer.json must be a JSON object".into());
        };
        match operation {
            "add-config-setting" => {
                let name = data["name"].as_str().ok_or("missing config setting name")?;
                let value: Json = serde_json::from_value(data["value"].clone())?;
                let config = root
                    .entry("config".into())
                    .or_insert_with(|| Json::Object(indexmap::IndexMap::new()));
                if let Json::Object(map) = config {
                    map.insert(name.to_owned(), value);
                }
            }
            "remove-config-setting" => {
                let name = data["name"].as_str().ok_or("missing config setting name")?;
                if let Some(Json::Object(map)) = root.get_mut("config") {
                    map.shift_remove(name);
                }
            }
            "add-property" => {
                let name = data["name"].as_str().ok_or("missing property name")?;
                let value: Json = serde_json::from_value(data["value"].clone())?;
                root.insert(name.to_owned(), value);
            }
            "remove-property" => {
                let name = data["name"].as_str().ok_or("missing property name")?;
                root.shift_remove(name);
            }
            "add-link" => {
                let kind = data["type"].as_str().ok_or("missing link type")?;
                let name = data["name"].as_str().ok_or("missing link name")?;
                let value = data["value"].as_str().ok_or("missing link value")?;
                let section = root
                    .entry(kind.to_owned())
                    .or_insert_with(|| Json::Object(indexmap::IndexMap::new()));
                if let Json::Object(map) = section {
                    map.insert(name.to_owned(), Json::Text(value.to_owned()));
                }
            }
            "remove-link" => {
                let kind = data["type"].as_str().ok_or("missing link type")?;
                let name = data["name"].as_str().ok_or("missing link name")?;
                if let Some(Json::Object(map)) = root.get_mut(kind) {
                    map.shift_remove(name);
                }
            }
            _ => return Err(format!("unknown config-edit operation {operation}").into()),
        }
        let bytes = doc.to_pretty_bytes()?;
        super::update::write_file(&self.manifest_path, &bytes)?;
        Ok(Json::Null)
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
    Rc::make_mut(&mut vm.builtin_fns).insert(b"phprs_composer_query".as_slice().into(), query);
}

fn query(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    fn argument(value: Option<&Zval>) -> &str {
        match value {
            Some(Zval::Str(value)) => std::str::from_utf8(value.as_ref()).unwrap_or_default(),
            _ => "",
        }
    }
    let service_value = args.get(0);
    let operation_value = args.get(1);
    let key_value = args.get(2);
    let service = argument(service_value.as_deref());
    let operation = argument(operation_value.as_deref());
    let key = argument(key_value.as_deref());
    let relative = matches!(args.get(3).as_deref(), Some(Zval::Bool(true)));
    let context = CURRENT.with(|current| current.borrow().clone());
    let result = (|| {
        let context = context.ok_or("no active Composer callback context")?;
        match service {
            "project" => context.package(),
            "config" => context.config()?.callback_value(operation, key, relative),
            "lock" => context.lock(operation, key),
            "version" => Ok(version::normalize(operation).map_or(Json::Null, Json::Text)),
            "constraint" => context.constraint_op(operation, key),
            "http" => context.http_transfer(operation, key),
            "auth" => context.set_auth(key),
            "config-edit" => context.config_edit(operation, key),
            "root-dir" => Ok(Json::Text(context.root.to_string_lossy().into_owned())),
            "manifest-path" => Ok(Json::Text(
                context.manifest_path.to_string_lossy().into_owned(),
            )),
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

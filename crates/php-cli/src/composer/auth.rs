use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use base64::Engine;
use curl::easy::List;
use serde_json::Value;
use url::Url;

use super::{Result, composer_home};

#[derive(Default)]
pub(super) struct Auth(HashMap<String, String>);

impl Auth {
    pub(super) fn load(root: &Path, manifest: &Value) -> Result<Self> {
        let mut basic = HashMap::new();
        let mut bearer = HashMap::new();
        let mut merge = |data: &Value| {
            for (section, target) in [("http-basic", &mut basic), ("bearer", &mut bearer)] {
                target.extend(
                    data[section]
                        .as_object()
                        .into_iter()
                        .flatten()
                        .map(|(host, value)| (host.to_ascii_lowercase(), value.clone())),
                );
            }
        };
        if let Some(home) = composer_home().map(|path| root.join(path)) {
            if let Some(config) = read(&home.join("config.json"))? {
                merge(&config["config"]);
            }
            if let Some(config) = read(&home.join("auth.json"))? {
                merge(&config);
            }
        }
        merge(&manifest["config"]);
        if let Some(config) = read(&root.join("auth.json"))? {
            merge(&config);
        }
        if let Some(config) = env::var_os("COMPOSER_AUTH").filter(|value| !value.is_empty()) {
            let config: Value = serde_json::from_slice(config.as_encoded_bytes())
                .map_err(|_| "COMPOSER_AUTH must be a valid JSON object")?;
            if !config.is_object() {
                return Err("COMPOSER_AUTH must be a valid JSON object".into());
            }
            merge(&config);
        }

        let mut headers = HashMap::new();
        for (host, entry) in basic {
            let username = entry["username"]
                .as_str()
                .ok_or("invalid HTTP Basic username")?;
            let password = entry["password"]
                .as_str()
                .ok_or("invalid HTTP Basic password")?;
            let credentials =
                base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"));
            headers.insert(host, format!("Authorization: Basic {credentials}"));
        }
        for (host, token) in bearer {
            let token = token
                .as_str()
                .filter(|token| {
                    !token.is_empty() && !token.bytes().any(|byte| byte.is_ascii_control())
                })
                .ok_or("invalid HTTP bearer token")?;
            headers.insert(host, format!("Authorization: Bearer {token}"));
        }
        Ok(Self(headers))
    }

    pub(super) fn github_oauth(root: &Path, manifest: &Value) -> Result<Vec<(String, String)>> {
        let mut tokens: HashMap<String, String> = HashMap::new();
        let mut merge = |data: &Value| {
            if let Some(map) = data["github-oauth"].as_object() {
                for (host, val) in map {
                    if let Some(tok) = val.as_str()
                        && !tok.is_empty()
                        && !tok.bytes().any(|b| b.is_ascii_control())
                    {
                        tokens.insert(host.to_ascii_lowercase(), tok.to_owned());
                    }
                }
            }
        };
        if let Some(home) = composer_home().map(|path| root.join(path)) {
            if let Some(config) = read(&home.join("config.json"))? {
                merge(&config["config"]);
            }
            if let Some(config) = read(&home.join("auth.json"))? {
                merge(&config);
            }
        }
        merge(&manifest["config"]);
        if let Some(config) = read(&root.join("auth.json"))? {
            merge(&config);
        }
        if let Some(config) = env::var_os("COMPOSER_AUTH").filter(|value| !value.is_empty()) {
            let config: Value = serde_json::from_slice(config.as_encoded_bytes())
                .map_err(|_| "COMPOSER_AUTH must be a valid JSON object")?;
            if config.is_object() {
                merge(&config);
            }
        }
        let mut list: Vec<(String, String)> = tokens.into_iter().collect();
        list.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(list)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn append(&self, url: &Url, headers: &mut List) -> Result<()> {
        if !matches!(url.scheme(), "http" | "https") {
            return Ok(());
        }
        if let Some(host) = url.host_str() {
            let key;
            let origin = if let Some(port) = url.port() {
                key = format!("{host}:{port}");
                key.as_str()
            } else {
                host
            };
            if let Some(header) = self.0.get(origin) {
                headers.append(header)?;
            }
        }
        Ok(())
    }
}

fn read(path: &Path) -> Result<Option<Value>> {
    match fs::read(path) {
        Ok(bytes) => {
            let value: Value = serde_json::from_slice(&bytes)
                .map_err(|_| format!("{} must be a valid JSON object", path.display()))?;
            if !value.is_object() {
                return Err(format!("{} must be a valid JSON object", path.display()).into());
            }
            Ok(Some(value))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display()).into()),
    }
}

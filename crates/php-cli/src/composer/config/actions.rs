use super::{
    Effective, Json, Map, OsString, PathBuf, Result, composer_home, fs, manifest_override, object,
    read, repository_config, scalar, set, text, write,
};
use std::process::ExitCode;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::composer) enum Command {
    Repository,
    Policy,
}

#[derive(Default)]
struct Options {
    global: bool,
    file: Option<PathBuf>,
    append: bool,
    before: Option<String>,
    after: Option<String>,
}

pub(in crate::composer) fn run(
    mut args: impl Iterator<Item = OsString>,
    command: Command,
) -> Result<ExitCode> {
    let mut options = Options::default();
    let mut directory = PathBuf::from(".");
    let mut positional = Vec::new();
    while let Some(arg) = args.next() {
        let arg = arg
            .into_string()
            .map_err(|_| "Composer arguments must be UTF-8")?;
        if arg == "--" {
            for arg in args {
                positional.push(
                    arg.into_string()
                        .map_err(|_| "Composer arguments must be UTF-8")?,
                );
            }
            break;
        }
        let (key, attached) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(key, value)| (key, Some(value)));
        let mut value = || -> Result<String> {
            if let Some(attached) = attached {
                return Ok(attached.into());
            }
            args.next()
                .ok_or_else(|| format!("missing value for {key}"))?
                .into_string()
                .map_err(|_| format!("{key} expects UTF-8").into())
        };
        match key {
            "-h" | "--help" => {
                match command {
                    Command::Repository => println!(
                        "Usage: php-rs composer repo [--global|--file FILE] [--append|--before NAME|--after NAME] <list|add|remove|set-url|get-url|enable|disable> [name] [arguments]"
                    ),
                    Command::Policy => println!(
                        "Usage: php-rs composer policy [--global|--file FILE] add-source <name> <url HTTPS-URL|JSON>"
                    ),
                }
                return Ok(ExitCode::SUCCESS);
            }
            "--global" | "-g" => options.global = true,
            "--file" | "-f" => options.file = Some(value()?.into()),
            "--working-dir" | "-d" => directory = value()?.into(),
            "--append" if command == Command::Repository => options.append = true,
            "--before" if command == Command::Repository => options.before = Some(value()?),
            "--after" if command == Command::Repository => options.after = Some(value()?),
            "--no-ansi" | "--ansi" | "--no-interaction" | "-n" | "--no-scripts"
            | "--no-plugins" | "--no-cache" => {}
            _ if key.starts_with('-') => return Err(format!("Unsupported option: {arg}").into()),
            _ => positional.push(arg),
        }
    }
    if options.global && options.file.is_some() {
        return Err("--file and --global can not be combined".into());
    }
    if positional.is_empty() {
        return Err("Not enough arguments (missing: \"action\").".into());
    }
    if positional.len() > 4 {
        return Err("Too many arguments, expected action, name, arg1 and arg2.".into());
    }

    let cwd = directory.canonicalize()?;
    let home = cwd.join(composer_home().ok_or("unable to determine the Composer home directory")?);
    let file = if options.global {
        home.join("config.json")
    } else if let Some(file) = &options.file {
        file.clone()
    } else {
        manifest_override().map_or_else(|| "./composer.json".into(), PathBuf::from)
    };
    let path = cwd.join(&file);
    if options.global {
        fs::create_dir_all(&home)?;
    }
    let parent = path.parent().ok_or("missing config directory")?;
    if !parent.exists() {
        return Err(format!(
            "File \"{}\" cannot be found in the current directory",
            file.display()
        )
        .into());
    }
    let lock = fs::File::open(parent)?;
    lock.lock()?;
    if !path.exists() {
        if options.global {
            write(
                &path,
                Map::from([("config".into(), Json::Object(Map::new()))]),
                true,
            )?;
        } else if (file.as_os_str() == "composer.json" || file.as_os_str() == "./composer.json")
            && home.canonicalize().is_ok_and(|home| home == cwd)
        {
            write(&path, Map::new(), false)?;
        } else {
            return Err(format!(
                "File \"{}\" cannot be found in the current directory",
                file.display()
            )
            .into());
        }
    }

    let action = positional[0].to_ascii_lowercase();
    let name = positional.get(1).map(String::as_str);
    let arg1 = positional.get(2).map(String::as_str);
    let arg2 = positional.get(3).map(String::as_str);
    if command == Command::Repository
        && matches!(
            action.as_str(),
            "list" | "ls" | "show" | "get-url" | "geturl"
        )
    {
        let auth = path.with_file_name("auth.json");
        // Composer loads the global configuration before merging the selected
        // file, even when the selected file is the global configuration itself.
        let config = Effective::load(&cwd, &home, &file, &path, &auth, false)?;
        report_repositories(&config.repositories, &action, name)?;
    } else {
        let mut document = read(&path)?;
        let changed = match command {
            Command::Repository => {
                edit_repositories(&mut document, &options, &action, name, arg1, arg2)?
            }
            Command::Policy => edit_policy(&mut document, &action, name, arg1, arg2)?,
        };
        if changed {
            write(&path, document, options.global)?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn report_repositories(repositories: &Map, action: &str, name: Option<&str>) -> Result<()> {
    if matches!(action, "get-url" | "geturl") {
        let name = name.ok_or("Usage: composer repo get-url <name>")?;
        let entry = repositories
            .get(name)
            .or_else(|| {
                repositories
                    .values()
                    .find(|entry| entry.get("name").and_then(text) == Some(name))
            })
            .ok_or_else(|| format!("There is no {name} repository defined"))?;
        let url = entry
            .get("url")
            .and_then(text)
            .ok_or_else(|| format!("The {name} repository does not have a URL"))?;
        println!("{url}");
        return Ok(());
    }
    for (key, entry) in repositories {
        let name = entry.get("name").and_then(text).unwrap_or(key);
        let kind = entry.get("type").and_then(text).unwrap_or("unknown");
        let description = match entry.get("url").and_then(text) {
            Some(url) => url.to_owned(),
            None => String::from_utf8(entry.to_pretty_bytes()?)?
                .trim_end_matches('\n')
                .to_owned(),
        };
        println!("[{name}] {kind} {description}");
    }
    if !repositories.values().any(|entry| {
        entry.get("type").and_then(text) == Some("composer")
            && entry
                .get("url")
                .and_then(text)
                .and_then(|url| url::Url::parse(url).ok())
                .and_then(|url| url.host_str().map(|host| host.ends_with("packagist.org")))
                == Some(true)
    }) {
        println!("[packagist.org] disabled");
    }
    Ok(())
}

fn edit_repositories(
    document: &mut Map,
    options: &Options,
    action: &str,
    name: Option<&str>,
    arg1: Option<&str>,
    arg2: Option<&str>,
) -> Result<bool> {
    let packagist = repository_config::PACKAGIST_NAME;
    match action {
        "add" => {
            let name = name.ok_or("You must pass a repository name. Example: composer repo add foo vcs https://example.org")?;
            let entry = entry_arguments(
                arg1,
                arg2,
                "You must pass the type and a url. Example: composer repo add foo vcs https://example.org",
            )?;
            if options.before.is_some() && options.after.is_some() {
                return Err("You can not combine --before and --after".into());
            }
            add_repository(document, options, name, entry)?;
        }
        "remove" | "rm" | "delete" => {
            let name = name.ok_or("You must pass the repository name to remove.")?;
            let removed = remove_repository(document, name);
            if matches!(name, "packagist" | "packagist.org") {
                let disable = Options {
                    append: true,
                    ..Options::default()
                };
                add_repository(document, &disable, packagist, Json::Bool(false))?;
            } else {
                return Ok(removed);
            }
        }
        "set-url" | "seturl" => {
            let (Some(name), Some(url)) = (name, arg1) else {
                return Err("Usage: composer repo set-url <name> <new-url>".into());
            };
            let entry = match document.get_mut("repositories") {
                Some(Json::Object(entries)) => entries.iter_mut().find_map(|(key, entry)| {
                    (key == name || entry.get("name").and_then(text) == Some(name)).then_some(entry)
                }),
                Some(Json::List(entries)) => entries
                    .iter_mut()
                    .find(|entry| entry.get("name").and_then(text) == Some(name)),
                _ => None,
            };
            if let Some(Json::Object(fields)) = entry
                && let Some(Json::Text(address)) = fields.get_mut("url")
            {
                *address = url.into();
            } else {
                return Ok(false);
            }
        }
        "enable" | "disable" => {
            let name =
                name.ok_or_else(|| format!("Usage: composer repo {action} packagist.org"))?;
            if !matches!(name, "packagist" | "packagist.org") {
                let suffix = if action == "disable" {
                    " Use add/remove for other repositories."
                } else {
                    ""
                };
                return Err(format!(
                    "Only packagist.org can be enabled/disabled using this command.{suffix}"
                )
                .into());
            }
            if action == "enable" {
                return Ok(remove_repository(document, packagist));
            }
            let disable = Options {
                append: options.append,
                ..Options::default()
            };
            add_repository(document, &disable, packagist, Json::Bool(false))?;
        }
        _ => return Err(format!(
            "Unknown action \"{action}\". Use list, add, remove, set-url, get-url, enable, disable"
        )
        .into()),
    }
    Ok(true)
}

fn entry_arguments(arg1: Option<&str>, arg2: Option<&str>, missing_url: &str) -> Result<Json> {
    let kind = arg1.ok_or("You must pass the type and a url, or a JSON string.")?;
    if kind.trim_start().starts_with('{') {
        return Ok(Json::Object(super::parse_document(kind.as_bytes())?));
    }
    let url = arg2.ok_or(missing_url)?;
    Ok(Json::Object(Map::from([
        ("type".into(), Json::Text(kind.into())),
        ("url".into(), Json::Text(url.into())),
    ])))
}

fn remove_repository(document: &mut Map, name: &str) -> bool {
    let Some(declarations) = document.get_mut("repositories") else {
        return false;
    };
    let (removed, empty) = match declarations {
        Json::Object(entries) => {
            let removed = if let Some(index) = entries
                .iter()
                .position(|(key, entry)| key == name || repository_matches(entry, name))
            {
                entries.shift_remove_index(index).is_some()
            } else {
                false
            };
            (removed, entries.is_empty())
        }
        Json::List(entries) => {
            let removed = if let Some(index) = entries
                .iter()
                .position(|entry| repository_matches(entry, name))
            {
                entries.remove(index);
                true
            } else {
                false
            };
            (removed, entries.is_empty())
        }
        _ => return false,
    };
    if removed && empty {
        document.shift_remove("repositories");
    }
    removed
}

fn repository_matches(entry: &Json, name: &str) -> bool {
    entry.get("name").and_then(text) == Some(name)
        || matches!(object(entry), Some(fields) if fields.len() == 1 && matches!(fields.get(name), Some(Json::Bool(false))))
}

fn add_repository(document: &mut Map, options: &Options, name: &str, entry: Json) -> Result<()> {
    remove_repository(document, name);
    let previous = document.get("repositories");
    let mut entries = match previous {
        Some(Json::List(entries)) => entries.clone(),
        Some(Json::Object(map)) => map
            .iter()
            .map(|(name, entry)| repository_entry(name, entry.clone()))
            .collect(),
        _ => Vec::new(),
    };
    let index = if let Some(reference) = options.before.as_ref().or(options.after.as_ref()) {
        entries
            .iter()
            .position(|entry| repository_matches(entry, reference))
            .ok_or_else(|| format!("The referenced repository \"{reference}\" does not exist."))?
            + usize::from(options.after.is_some())
    } else if options.append {
        entries.len()
    } else {
        0
    };
    entries.insert(index, repository_entry(name, entry));
    document.insert("repositories".into(), Json::List(entries));
    Ok(())
}

fn repository_entry(name: &str, entry: Json) -> Json {
    match entry {
        Json::Object(mut fields) => {
            if !name.is_empty() && name.parse::<f64>().is_err() {
                fields.shift_remove("name");
                fields.shift_insert(0, "name".into(), Json::Text(name.into()));
            }
            Json::Object(fields)
        }
        entry => Json::Object(Map::from([(name.into(), entry)])),
    }
}

fn edit_policy(
    document: &mut Map,
    action: &str,
    name: Option<&str>,
    arg1: Option<&str>,
    arg2: Option<&str>,
) -> Result<bool> {
    if action != "add-source" {
        return Err(format!("Unknown action \"{action}\". Use add-source.").into());
    }
    let name = name.ok_or("You must pass a dependency policy name. Example: composer policy add-source my-policy url https://example.org")?;
    if matches!(name, "advisories" | "malware" | "abandoned" | "cooldown") {
        return Err(format!("Built-in dependency policy \"{name}\" does not support sources. Use `composer config policy.{name}.<field>` to configure it.").into());
    }
    if name.starts_with("ignore") {
        return Err(format!("\"{name}\" starts with reserved prefix \"ignore\".").into());
    }
    if matches!(
        name,
        "package"
            | "packages"
            | "license"
            | "licence"
            | "licenses"
            | "licences"
            | "support"
            | "maintenance"
            | "security"
            | "minimum-release-age"
    ) {
        return Err(format!("\"{name}\" is reserved for future use.").into());
    }
    if name.is_empty() || name.contains('.') {
        return Err(format!("Invalid dependency policy name \"{name}\".").into());
    }
    let source = entry_arguments(
        arg1,
        arg2,
        "You must pass the source type and a url. Example: composer policy add-source my-policy url https://example.org",
    )?;
    let kind = source
        .get("type")
        .filter(|value| !matches!(value, Json::Null))
        .ok_or("Source configuration is missing the \"type\" field.")?;
    if text(kind) != Some("url") {
        return Err(format!(
            "Unsupported source type \"{}\". Only \"url\" is currently supported.",
            scalar(kind)?
        )
        .into());
    }
    let url = source
        .get("url")
        .and_then(text)
        .ok_or("Source configuration is missing a string \"url\" field.")?;
    if !url.starts_with("https://") {
        return Err(format!(
            "Source URL for policy list \"{name}\" must start with \"https://\"; got \"{url}\"."
        )
        .into());
    }
    let mut policy = document
        .get("config")
        .and_then(|config| config.get("policy"))
        .and_then(object)
        .cloned()
        .unwrap_or_default();
    let mut block = policy
        .get(name)
        .and_then(object)
        .cloned()
        .unwrap_or_default();
    let mut sources = match block.get("sources") {
        Some(Json::List(sources)) => sources.clone(),
        _ => Vec::new(),
    };
    if sources.iter().any(|entry| {
        entry.get("type").and_then(text) == Some("url")
            && entry.get("url").and_then(text) == Some(url)
    }) {
        println!("Source {url} already present in policy {name}");
        return Ok(false);
    }
    sources.push(source);
    block.insert("sources".into(), Json::List(sources));
    policy.insert(name.into(), Json::Object(block));
    set(document, &["config", "policy"], Json::Object(policy))?;
    Ok(true)
}

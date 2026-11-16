use std::collections::HashSet;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::{Regex, RegexBuilder};
use serde_json::Value;

use super::{
    Result,
    constraint::Constraint,
    dump_autoload, install, license,
    lockfile::{Json, is_platform, path_for_manifest},
    manifest_override, platform_install, repository,
    require::Edit,
    search::{self, Mode, Query},
    update, validate,
};

const FIELDS: &[&str] = &[
    "name",
    "description",
    "type",
    "homepage",
    "require",
    "require-dev",
    "license",
    "autoload",
];
const OPTIONS: &[&str] = &[
    "name",
    "description",
    "author",
    "type",
    "homepage",
    "require",
    "require-dev",
    "stability",
    "license",
    "repository",
    "autoload",
];

type Document = IndexMap<String, Json>;

#[derive(Default)]
struct Options {
    values: IndexMap<String, Vec<String>>,
    no_cache: bool,
    no_plugins: bool,
    no_scripts: bool,
    no_interaction: bool,
}

impl Options {
    fn get(&self, name: &str) -> Option<&str> {
        self.values.get(name)?.last().map(String::as_str)
    }

    fn set(&mut self, name: &str, value: Option<String>) {
        if let Some(value) = value {
            self.values.insert(name.into(), vec![value]);
        } else {
            self.values.shift_remove(name);
        }
    }

    fn nested_args(&self, root: &Path) -> Vec<OsString> {
        let mut args = vec![
            "--working-dir".into(),
            root.as_os_str().into(),
            "--no-interaction".into(),
        ];
        for (enabled, flag) in [
            (self.no_cache, "--no-cache"),
            (self.no_plugins, "--no-plugins"),
            (self.no_scripts, "--no-scripts"),
        ] {
            if enabled {
                args.push(flag.into());
            }
        }
        args
    }
}

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut options = Options::default();
    let mut cwd = PathBuf::from(".");
    while let Some(arg) = args.next() {
        let arg = arg
            .into_string()
            .map_err(|_| "Composer init arguments must be UTF-8")?;
        let (key, attached) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(key, value)| (key, Some(value)));
        let key = match key {
            "--help" | "-h" => {
                println!(
                    "Usage: php-rs composer init [--name NAME] [--description TEXT] [--author AUTHOR] [--type TYPE] [--homepage URL] [--require PACKAGE:VERSION] [--require-dev PACKAGE:VERSION] [--stability STABILITY] [--license LICENSE] [--repository REPO] [--autoload PATH] [--no-interaction]"
                );
                return Ok(ExitCode::SUCCESS);
            }
            "--no-interaction" | "-n" => {
                options.no_interaction = true;
                continue;
            }
            "--no-cache" => {
                options.no_cache = true;
                continue;
            }
            "--no-plugins" => {
                options.no_plugins = true;
                continue;
            }
            "--no-scripts" => {
                options.no_scripts = true;
                continue;
            }
            "--no-ansi" | "--ansi" => continue,
            "-s" => "stability",
            "-l" => "license",
            "-a" => "autoload",
            "-d" => "working-dir",
            arg => arg.strip_prefix("--").unwrap_or_default(),
        };
        if !OPTIONS.contains(&key) && key != "working-dir" {
            return Err(format!("unsupported init argument: {arg}").into());
        }
        let value = match attached {
            Some(value) => value.to_owned(),
            None => args
                .next()
                .ok_or_else(|| format!("The \"--{key}\" option requires a value."))?
                .into_string()
                .map_err(|_| "Composer init arguments must be UTF-8")?,
        };
        if key == "working-dir" {
            cwd = value.into();
        } else if matches!(key, "require" | "require-dev" | "repository") {
            options.values.entry(key.into()).or_default().push(value);
        } else {
            options.set(key, Some(value));
        }
    }
    let root = cwd.canonicalize()?;
    let file = manifest_override()
        .map(|file| file.trim().to_owned())
        .filter(|file| !file.is_empty())
        .unwrap_or_else(|| "./composer.json".into());
    let path = root.join(&file);
    if path.is_dir() {
        return Err(format!("The COMPOSER environment variable is set to {file} which is a directory, this variable should point to a composer.json or be left unset.").into());
    }
    let interactive = !options.no_interaction
        && (env::var("COMPOSER_TESTS_ARE_RUNNING").as_deref() == Ok("1")
            || (io::stdin().is_terminal() && !env_truthy("COMPOSER_NO_INTERACTION")));
    defaults(&root, &mut options);
    let repositories = options
        .values
        .get("repository")
        .into_iter()
        .flatten()
        .map(|repo| repository_option(&root, repo))
        .collect::<Result<Vec<_>>>()?;
    let mut input = io::stdin().lock();
    if interactive {
        interact(&mut input, &root, &file, &mut options, &repositories)?;
    }
    let document = manifest(&options, &repositories)?;
    let bytes = Json::Object(document).to_pretty_bytes()?;
    let decoded: Value = serde_json::from_slice(&bytes)?;
    if interactive {
        eprintln!("\n{}", String::from_utf8_lossy(&bytes));
        if !confirm(&mut input, "Do you confirm generation [yes]? ")? {
            eprintln!("Command aborted");
            return Ok(ExitCode::FAILURE);
        }
    } else {
        eprintln!("Writing {file}");
    }
    let errors = validate::schema_errors(&decoded);
    if !errors.is_empty() {
        eprintln!("Schema validation error, aborting");
        eprintln!("\"{file}\" does not match the expected JSON schema:");
        for error in errors {
            eprintln!(" - {error}");
        }
        return Ok(ExitCode::FAILURE);
    }
    let parent = path.parent().ok_or("missing composer.json directory")?;
    fs::create_dir_all(parent)?;
    let lock = fs::File::open(parent)?;
    lock.lock()?;
    update::write_file(&path, &bytes)?;
    drop(lock);

    let autoload = options
        .get("autoload")
        .filter(|path| !path.is_empty() && *path != "0");
    let dependencies = ["require", "require-dev"].iter().any(|key| {
        decoded[key]
            .as_object()
            .is_some_and(|links| !links.is_empty())
    });
    if let Some(autoload) = autoload {
        fs::create_dir_all(root.join(autoload))?;
        if !dependencies && dump_autoload::run(options.nested_args(&root).into_iter()).is_err() {
            eprintln!("Could not run dump-autoload.");
        }
    }
    if interactive && root.join(".git").is_dir() {
        git_files(&mut input, &root, options.get("type"))?;
    }
    if interactive
        && dependencies
        && confirm(
            &mut input,
            "Would you like to install dependencies now [yes]? ",
        )?
    {
        let result = (|| -> Result<ExitCode> {
            let Some(mut install_options) =
                install::parse_options(options.nested_args(&root).into_iter())?
            else {
                return Ok(ExitCode::SUCCESS);
            };
            install_options.lock_path = Some(path_for_manifest(&path));
            install_options.audit.for_update(false)?;
            install_options.enable_config(&decoded)?;
            update::resolve_and_install(&root, &bytes, &decoded, install_options, false)
        })();
        if result.is_err() {
            eprintln!(
                "Could not update dependencies. Run \x60composer update\x60 to see more information."
            );
        }
    }
    if let Some(autoload) = autoload {
        let namespace = namespace(options.get("name").unwrap_or_default());
        eprintln!("PSR-4 autoloading configured. Use \"namespace {namespace};\" in {autoload}");
        eprintln!("Include the Composer autoloader with: require 'vendor/autoload.php';");
    }
    Ok(ExitCode::SUCCESS)
}

fn env_truthy(key: &str) -> bool {
    env::var(key).is_ok_and(|value| !value.is_empty() && value != "0")
}

fn defaults(root: &Path, options: &mut Options) {
    let environment = |key| {
        env::var(key)
            .ok()
            .filter(|value| !value.is_empty() && value != "0")
    };
    let git = std::cell::LazyCell::new(|| {
        Command::new("git")
            .args(["config", "-l"])
            .current_dir(root)
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| {
                String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .filter_map(|line| {
                        let (key, value) = line.split_once('=')?;
                        Some((key.to_owned(), value.to_owned()))
                    })
                    .collect::<std::collections::HashMap<_, _>>()
            })
            .unwrap_or_default()
    });
    if options.get("name").is_none() {
        let name = sanitize(&root.file_name().unwrap_or_default().to_string_lossy());
        let vendor = environment("COMPOSER_DEFAULT_VENDOR")
            .or_else(|| git.get("github.user").cloned())
            .or_else(|| environment("USERNAME"))
            .or_else(|| environment("USER"))
            .unwrap_or_else(|| name.clone());
        options.set("name", Some(format!("{}/{name}", sanitize(&vendor))));
    }
    if options.get("author").is_none() {
        let name = environment("COMPOSER_DEFAULT_AUTHOR").or_else(|| git.get("user.name").cloned());
        let email =
            environment("COMPOSER_DEFAULT_EMAIL").or_else(|| git.get("user.email").cloned());
        if let (Some(name), Some(email)) = (name, email) {
            options.set("author", Some(format!("{name} <{email}>")));
        }
    }
}

fn sanitize(value: &str) -> String {
    static CAMEL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"([a-z])([A-Z])|([A-Z])([A-Z][a-z])").unwrap());
    static INVALID: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[_.-]+|[_.-]+$|[^a-z0-9_.-]").unwrap());
    static REPEATED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([_.-]){2,}").unwrap());
    let lower = CAMEL.replace_all(value, "$1$3-$2$4").to_ascii_lowercase();
    REPEATED
        .replace_all(&INVALID.replace_all(&lower, ""), "$1")
        .into_owned()
}

fn name_error(name: &str) -> Option<String> {
    static NAME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A[a-z0-9]([_.-]?[a-z0-9]+)*/[a-z0-9](([_.]|-{1,2})?[a-z0-9]+)*\z").unwrap()
    });
    (!NAME.is_match(name)).then(|| format!(
        "The package name {name} is invalid, it should be lowercase and have a vendor name, a forward slash, and a package name, matching: [a-z0-9_.-]+/[a-z0-9_.-]+"
    ))
}

fn author(value: &str) -> Result<Json> {
    static AUTHOR: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"\A(?P<name>[- .,\p{L}\p{N}\p{Mn}'’"()]+)(?:\s+<(?P<email>.+?)>)?\z"#).unwrap()
    });
    let parts = AUTHOR.captures(value).ok_or(
        "Invalid author string.  Must be in the formats: Jane Doe or John Smith <john@example.com>",
    )?;
    let mut data = Document::from([("name".into(), Json::Text(parts["name"].trim().into()))]);
    if let Some(email) = parts.name("email") {
        let email = email.as_str();
        let address =
            serde_json::json!({"authors": [{"name": parts["name"].trim(), "email": email}]});
        if email.len() > 320 || !validate::schema_errors(&address).is_empty() {
            return Err(format!("Invalid email \"{email}\"").into());
        }
        data.insert("email".into(), Json::Text(email.into()));
    }
    Ok(Json::Object(data))
}

fn namespace(name: &str) -> String {
    name.split('/')
        .map(|part| {
            part.split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|word| !word.is_empty())
                .map(|word| word[..1].to_ascii_uppercase() + &word[1..])
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\\")
}

fn repository_option(root: &Path, argument: &str) -> Result<Json> {
    let composer = |address: String| {
        Json::Object(Document::from([
            ("type".into(), Json::Text("composer".into())),
            ("url".into(), Json::Text(address)),
        ]))
    };
    if argument
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http"))
    {
        return Ok(composer(argument.into()));
    }
    let path = root.join(argument);
    if path.extension().is_some_and(|ext| ext == "json") {
        let index = install::read_json(&path)?;
        if ["packages", "includes", "provider-includes"]
            .iter()
            .any(|key| {
                index[key].as_array().is_some_and(|x| !x.is_empty())
                    || index[key].as_object().is_some_and(|x| !x.is_empty())
            })
        {
            return Ok(composer(format!(
                "file://{}",
                path.canonicalize()?.display()
            )));
        }
        return Ok(Json::Object(Document::from([
            ("type".into(), Json::Text("filesystem".into())),
            ("json".into(), Json::Object(Document::new())),
        ])));
    }
    if argument.starts_with('{') {
        return Ok(serde_json::from_str(argument)?);
    }
    let argument = if let Ok(mut url) = url::Url::parse(argument) {
        let _ = url.set_username("");
        let _ = url.set_password(None);
        url.set_query(None);
        url.to_string()
    } else {
        argument.into()
    };
    Err(format!("Invalid repository url ({argument}) given. Has to be a .json file, an http url or a JSON object.").into())
}

fn pairs(values: &[String]) -> Vec<(String, Option<String>)> {
    static WILDCARD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)[a-z0-9_/-]\*|\*[a-z0-9_/-]").unwrap());
    let mut pairs = Vec::new();
    let mut values = values.iter().peekable();
    while let Some(value) = values.next() {
        let value = value.trim();
        let (name, version) = if let Some((name, version)) = value.split_once([':', '=', ' ']) {
            (name, Some(version.to_owned()))
        } else if values.peek().is_some_and(|next| {
            !next.contains('/') && !WILDCARD.is_match(next) && !is_platform(next)
        }) {
            (value, values.next().cloned())
        } else {
            (value, None)
        };
        pairs.push((name.to_owned(), version));
    }
    pairs
}

fn requirements(values: &[String]) -> Result<Json> {
    Ok(Json::Object(
        pairs(values)
            .into_iter()
            .map(|(name, version)| {
                let version = version.ok_or_else(|| {
                    format!("Option {name} is missing a version constraint, use e.g. {name}:^1.0")
                })?;
                Ok((name, Json::Text(version)))
            })
            .collect::<Result<Document>>()?,
    ))
}

fn manifest(options: &Options, repositories: &[Json]) -> Result<Document> {
    let name = options.get("name").unwrap_or_default();
    if let Some(error) = name_error(name) {
        return Err(error.into());
    }
    let mut data = Document::new();
    for &key in FIELDS {
        let Some(value) = options.get(key) else {
            continue;
        };
        let entry = match key {
            "require" | "require-dev" => requirements(&options.values[key])?,
            "autoload" => Json::Object(Document::from([(
                "psr-4".into(),
                Json::Object(Document::from([(
                    format!("{}\\", namespace(name)),
                    Json::Text(value.into()),
                )])),
            )])),
            _ => Json::Text(value.into()),
        };
        data.insert(key.into(), entry);
    }
    if let Some(value) = options.get("author") {
        data.insert("authors".into(), Json::List(vec![author(value)?]));
    }
    if !repositories.is_empty() {
        data.insert("repositories".into(), Json::List(repositories.to_vec()));
    }
    if let Some(value) = options.get("stability") {
        data.insert("minimum-stability".into(), Json::Text(value.into()));
    }
    data.entry("require".into())
        .or_insert_with(|| Json::Object(Document::new()));
    Ok(data)
}

fn ask(input: &mut impl BufRead, question: &str, fallback: Option<&str>) -> Result<Option<String>> {
    let mut stderr = io::stderr().lock();
    stderr.write_all(question.as_bytes())?;
    stderr.flush()?;
    drop(stderr);
    let mut answer = String::new();
    let count = input.read_line(&mut answer)?;
    let answer = answer.trim();
    if count > 0 && !answer.is_empty() {
        Ok(Some(answer.to_owned()))
    } else {
        Ok(fallback.map(str::to_owned))
    }
}

fn confirm(input: &mut impl BufRead, question: &str) -> Result<bool> {
    Ok(ask(input, question, Some("yes"))?.is_some_and(|answer| answer.starts_with(['y', 'Y'])))
}

fn interact(
    input: &mut impl BufRead,
    root: &Path,
    file: &str,
    options: &mut Options,
    repositories: &[Json],
) -> Result<()> {
    let welcome = "Welcome to the Composer config generator";
    let padding = " ".repeat(welcome.len() + 4);
    eprintln!(
        "\n{padding}\n  {welcome}  \n{padding}\n\n\nThis command will guide you through creating your composer.json config.\n"
    );
    let default = options.get("name").unwrap_or_default();
    let question = format!("Package name (<vendor>/<name>) [{default}]: ");
    loop {
        let name = ask(input, &question, None)?;
        let name = name.as_deref().unwrap_or(default);
        if let Some(error) = name_error(name) {
            if name == default {
                return Err(error.into());
            }
            eprintln!("{error}");
            continue;
        }
        options.set("name", Some(name.to_owned()));
        break;
    }
    let default = options
        .get("description")
        .filter(|value| *value != "0" && !value.is_empty());
    options.set(
        "description",
        ask(
            input,
            &format!("Description [{}]: ", default.unwrap_or_default()),
            default,
        )?,
    );
    let default = options.get("author").map(str::to_owned);
    let label = default
        .as_ref()
        .map(|value| format!("{value}, "))
        .unwrap_or_default();
    loop {
        let value = ask(input, &format!("Author [{label}n to skip]: "), None)?;
        let selected = value.as_deref().or(default.as_deref());
        match selected {
            Some("n" | "no") => {
                options.set("author", None);
                break;
            }
            None => {
                options.set("author", None);
                break;
            }
            Some(value) => match author(value) {
                Ok(_) => {
                    options.set("author", Some(value.into()));
                    break;
                }
                Err(error) if options.get("author") == Some(value) => return Err(error),
                Err(error) => eprintln!("{error}"),
            },
        }
    }
    let default = options
        .get("stability")
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    loop {
        let value = ask(
            input,
            &format!(
                "Minimum Stability [{}]: ",
                default.as_deref().unwrap_or_default()
            ),
            default.as_deref(),
        )?;
        if let Some(value) = value.as_deref() {
            if !matches!(value, "stable" | "RC" | "beta" | "alpha" | "dev") {
                let error = format!(
                    "Invalid minimum stability \"{value}\". Must be empty or one of: stable, RC, beta, alpha, dev"
                );
                if default.as_deref() == Some(value) {
                    return Err(error.into());
                }
                eprintln!("{error}");
                continue;
            }
        }
        options.set("stability", value);
        break;
    }
    let default = options.get("type");
    options.set(
        "type",
        ask(
            input,
            &format!(
                "Package Type (e.g. library, project, metapackage, composer-plugin) [{}]: ",
                default.unwrap_or_default()
            ),
            default,
        )?,
    );
    let default = options.get("license").map(str::to_owned).or_else(|| {
        env::var("COMPOSER_DEFAULT_LICENSE")
            .ok()
            .filter(|value| !value.is_empty())
    });
    let selected = ask(
        input,
        &format!("License [{}]: ", default.as_deref().unwrap_or_default()),
        default.as_deref(),
    )?;
    if let Some(value) = &selected
        && value != "proprietary"
        && !license::valid_expression(value)?
    {
        return Err(format!("Invalid license provided: {value}. Only SPDX license identifiers (https://spdx.org/licenses/) or \"proprietary\" are accepted.").into());
    }
    options.set("license", selected);
    eprintln!("\nDefine your dependencies.\n");
    for (section, label) in [
        ("require", "dependencies"),
        ("require-dev", "dev dependencies"),
    ] {
        if options.get(section).is_some()
            || confirm(
                input,
                &format!("Would you like to define your {label} ({section}) interactively [yes]? "),
            )?
        {
            let values = discover(input, root, file, options, repositories, section)?;
            if !values.is_empty() {
                options.values.insert(section.into(), values);
            }
        }
    }
    let namespace = namespace(options.get("name").unwrap_or_default());
    let default = options
        .get("autoload")
        .filter(|path| !path.is_empty())
        .unwrap_or("src/")
        .to_owned();
    let question = format!(
        "Add PSR-4 autoload mapping? Maps namespace \"{namespace}\" to the entered relative path. [{default}, n to skip]: "
    );
    static PATH: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\A[^/][A-Za-z0-9\-_/]+/\z").unwrap());
    loop {
        let path = match ask(input, &question, None)? {
            Some(path) if matches!(path.as_str(), "n" | "no") => None,
            Some(path) => {
                if !PATH.is_match(&path) {
                    eprintln!(
                        "The src folder name \"{path}\" is invalid. Please add a relative path with tailing forward slash. [A-Za-z0-9_-/]+/"
                    );
                    continue;
                }
                Some(path)
            }
            None => Some(default.clone()),
        };
        options.set("autoload", path);
        break;
    }
    Ok(())
}

fn discovery_manifest(
    options: &Options,
    repositories: &[Json],
    section: &str,
    requested: Option<&str>,
) -> Result<(Vec<u8>, Value)> {
    let mut data = Document::from([("repositories".into(), Json::List(repositories.to_vec()))]);
    if let Some(stability) = options.get("stability") {
        data.insert("minimum-stability".into(), Json::Text(stability.into()));
    }
    if let Some(name) = requested {
        data.insert(
            section.into(),
            Json::Object(Document::from([(name.into(), Json::Text("*".into()))])),
        );
    }
    let source = Json::Object(data).to_pretty_bytes()?;
    let manifest = serde_json::from_slice(&source)?;
    Ok((source, manifest))
}

fn discover(
    input: &mut impl BufRead,
    root: &Path,
    file: &str,
    options: &Options,
    repositories: &[Json],
    section: &str,
) -> Result<Vec<String>> {
    let infer = |name: &str| -> Result<String> {
        let (bytes, manifest) = discovery_manifest(options, repositories, section, Some(name))?;
        Edit::recommend_one(root, &bytes, &manifest, name, options.no_cache)
    };
    if let Some(values) = options.values.get(section) {
        return pairs(values)
            .into_iter()
            .map(|(name, constraint)| {
                let constraint = match constraint {
                    Some(constraint) => constraint,
                    None => infer(&name)?,
                };
                Ok(format!("{name} {constraint}"))
            })
            .collect();
    }
    let (source, manifest) = discovery_manifest(options, repositories, section, None)?;
    let mut required = Vec::new();
    let mut existing = HashSet::new();
    while let Some(text) = ask(input, "Search for a package: ", None)? {
        let query = Query {
            pattern: RegexBuilder::new(&regex::escape(&text))
                .case_insensitive(true)
                .build()?,
            mode: Mode::FullText,
            text: text.clone(),
            kind: None,
        };
        let mut matches = search::packages(&platform_install::show_packages(&Value::Null)?, &query);
        matches.extend(repository::search(
            root,
            &source,
            &manifest,
            &query,
            options.no_cache,
        )?);
        let mut seen = HashSet::new();
        let matches: Vec<_> = matches
            .iter()
            .filter_map(|entry| search::field(entry, "name"))
            .filter(|name| !existing.contains(*name) && seen.insert(*name))
            .collect();
        let exact = matches.contains(&text.as_str());
        let selection = if !matches.is_empty() && !exact {
            eprintln!("\nFound {} packages matching {text}\n", matches.len());
            for (index, name) in matches.iter().enumerate() {
                eprintln!(" {:>5} {name} ", format!("[{index}]"));
            }
            eprintln!();
            let Some(answer) = ask(
                input,
                "Enter package # to add, or the complete package name if it is not listed: ",
                None,
            )?
            else {
                continue;
            };
            answer
                .parse::<usize>()
                .ok()
                .and_then(|index| matches.get(index))
                .map_or(answer.clone(), |name| (*name).to_owned())
        } else {
            text
        };
        let (name, constraint) = pairs(&[selection]).pop().expect("one package selection");
        if !install::valid_package_name(&name) && !is_platform(&name) {
            eprintln!("Not a valid selection");
            continue;
        }
        let constraint = if let Some(constraint) = constraint {
            Some(constraint)
        } else {
            ask(
                input,
                "Enter the version constraint to require (or leave blank to use the latest version): ",
                None,
            )?
        };
        let constraint = match constraint {
            Some(constraint) if Constraint::parse(&constraint).is_some() => constraint,
            Some(constraint) => {
                eprintln!("Invalid version constraint {constraint} in {file}");
                continue;
            }
            None => infer(&name)?,
        };
        existing.insert(name.clone());
        required.push(format!("{name} {constraint}"));
    }
    Ok(required)
}

fn git_files(input: &mut impl BufRead, root: &Path, kind: Option<&str>) -> Result<()> {
    let ignore = root.join(".gitignore");
    if !read_lines(&ignore)?.lines().any(|line| {
        matches!(
            line.strip_prefix('/').unwrap_or(line),
            "vendor" | "vendor/" | "vendor/*"
        )
    }) && confirm(
        input,
        "Would you like the vendor directory added to your .gitignore [yes]? ",
    )? {
        append_rule(&ignore, "/vendor/")?;
    }
    if kind.is_none_or(|kind| kind == "library") {
        let attributes = root.join(".gitattributes");
        if !read_lines(&attributes)?.lines().any(|line| {
            let mut words = line.split_whitespace();
            matches!(words.next(), Some("composer.lock" | "/composer.lock"))
                && words.last() == Some("export-ignore")
        }) && confirm(
            input,
            "Would you like composer.lock marked as export-ignore in your .gitattributes [yes]? ",
        )? {
            append_rule(&attributes, "composer.lock export-ignore")?;
        }
    }
    Ok(())
}

fn read_lines(path: &Path) -> Result<String> {
    Ok(String::from_utf8_lossy(&update::read_optional(path)?.unwrap_or_default()).into_owned())
}

fn append_rule(path: &Path, rule: &str) -> Result<()> {
    let mut content = update::read_optional(path)?.unwrap_or_default();
    if !content.is_empty() && !content.ends_with(b"\n") {
        content.push(b'\n');
    }
    content.extend_from_slice(rule.as_bytes());
    content.push(b'\n');
    // Update the destination of an existing Git configuration symlink.
    let destination = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    update::write_file(&destination, &content)?;
    Ok(())
}

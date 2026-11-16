use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use indexmap::{IndexMap, IndexSet};
use serde_json::Value;

use super::{Result, install, lockfile::Json, repository, update};

type Funding = BTreeMap<String, IndexMap<String, Vec<String>>>;

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode> {
    let mut directory = PathBuf::from(".");
    let mut format = "text".to_owned();
    let mut no_cache = false;
    while let Some(arg) = args.next() {
        let arg = arg.to_str().ok_or("Composer fund argument must be UTF-8")?;
        match arg {
            "-h" | "--help" => {
                println!("Usage: php-rs composer fund [--format text|json]");
                return Ok(ExitCode::SUCCESS);
            }
            "-f" | "--format" => {
                format = args
                    .next()
                    .ok_or("missing funding format")?
                    .into_string()
                    .map_err(|_| "funding format must be UTF-8")?;
            }
            "-d" | "--working-dir" => {
                directory = args.next().ok_or("missing working directory")?.into();
            }
            "--no-cache" => no_cache = true,
            "--no-ansi" | "--no-plugins" | "--no-scripts" | "--no-interaction" | "-n" => {}
            arg if arg.starts_with("--format=") => format = arg["--format=".len()..].into(),
            arg if arg.starts_with("--working-dir=") => {
                directory = arg["--working-dir=".len()..].into();
            }
            _ => return Err(format!("unsupported fund argument: {arg}").into()),
        }
    }
    if !matches!(format.as_str(), "text" | "json") {
        eprintln!(r#"Unsupported format "{format}". See help for supported formats."#);
        return Ok(ExitCode::FAILURE);
    }
    let root = directory.canonicalize()?;
    let path = super::manifest_path(&root);
    let source = std::fs::read(&path)?;
    let manifest = install::json_from_bytes(&path, &source)?;
    let installed_path = root
        .join(install::configured_vendor_directory(&manifest))
        .join("composer/installed.json");
    let installed = update::read_optional(&installed_path)?
        .map(|bytes| serde_json::from_slice::<Value>(&bytes))
        .transpose()?
        .unwrap_or(Value::Null);
    let packages = installed
        .as_array()
        .or_else(|| installed["packages"].as_array())
        .map(Vec::as_slice)
        .unwrap_or_default();
    let names = packages
        .iter()
        .filter_map(|package| Some(package["name"].as_str()?.to_ascii_lowercase()))
        .filter(|name| install::valid_package_name(name))
        .collect::<IndexSet<_>>();
    let remote =
        repository::load_default_branch_funding(&root, &source, &manifest, &names, no_cache)?;

    let mut funding = Funding::new();
    for package in remote.values() {
        collect(&mut funding, package);
    }
    for package in packages {
        if let Some(name) = package["name"].as_str()
            && !remote.contains_key(&name.to_ascii_lowercase())
        {
            collect(&mut funding, package);
        }
    }
    if format == "json" {
        let data = if funding.is_empty() {
            Json::List(Vec::new())
        } else {
            Json::Object(
                funding
                    .into_iter()
                    .map(|(vendor, links)| {
                        let links = links
                            .into_iter()
                            .map(|(url, names)| {
                                (url, Json::List(names.into_iter().map(Json::Text).collect()))
                            })
                            .collect();
                        (vendor, Json::Object(links))
                    })
                    .collect(),
            )
        };
        io::stdout().lock().write_all(&data.to_pretty_bytes()?)?;
    } else {
        print_funding(&funding);
    }
    Ok(ExitCode::SUCCESS)
}

fn collect(funding: &mut Funding, package: &Value) {
    let Some((vendor, name)) = package["name"]
        .as_str()
        .and_then(|name| name.split_once('/'))
    else {
        return;
    };
    for option in package["funding"].as_array().into_iter().flatten() {
        let Some(url) = option["url"]
            .as_str()
            .filter(|url| !url.is_empty() && *url != "0")
        else {
            continue;
        };
        let url = if option["type"] == "github"
            && let Some(user) = url.strip_prefix("https://github.com/")
            && !user.is_empty()
            && !user.contains('/')
        {
            format!("https://github.com/sponsors/{user}")
        } else {
            url.to_owned()
        };
        funding
            .entry(vendor.to_owned())
            .or_default()
            .entry(url)
            .or_default()
            .push(name.to_owned());
    }
}

fn print_funding(funding: &Funding) {
    if funding.is_empty() {
        println!(
            "No funding links were found in your package dependencies. This doesn't mean they don't need your support!"
        );
        return;
    }
    println!(
        "The following packages were found in your dependencies which publish funding information:"
    );
    let mut previous = Vec::new();
    for (vendor, links) in funding {
        println!("\n{vendor}");
        for (url, packages) in links {
            if previous != *packages {
                println!("  {}", packages.join(", "));
                previous.clone_from(packages);
            }
            println!("    {url}");
        }
    }
    println!("\nPlease consider following these links and sponsoring the work of package authors!");
    println!("Thank you!");
}

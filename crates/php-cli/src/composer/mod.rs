mod archive;

use std::env;
use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Duration;

use curl::easy::{Easy2, Handler, WriteError};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const VERSION: &str = "2.11.2";
const PHAR_SIZE: u64 = 3_815_650;
const PHAR_SHA256: &str = "dd158c0afd41d15fac89e1b4e47b5d42911fe316c3687cd5edac98319b25d028";
const BRIDGE: &str = include_str!("bridge.php");

pub(super) fn dispatch(mut args: impl Iterator<Item = OsString>) -> Option<ExitCode> {
    let result = match args.next()?.to_str()? {
        "composer" => run(args.collect()),
        "--composer-extract-zip" => archive::serve().map(|()| ExitCode::SUCCESS),
        "--composer-prune-zip" => archive::prune_cache(args).map(|()| ExitCode::SUCCESS),
        _ => return None,
    };
    Some(result.unwrap_or_else(|error| {
        eprintln!("php-rs composer: {error}");
        ExitCode::FAILURE
    }))
}

fn run(args: Vec<OsString>) -> Result<ExitCode> {
    // These commands use Composer's normal application without install or
    // download tuning. Let Symfony parse their options in the official PHAR.
    let upstream = args.is_empty()
        || matches!(
            args.first().and_then(|arg| arg.to_str()),
            Some("about" | "audit" | "check-platform-reqs" | "help" | "list" | "show" | "validate")
        )
        || matches!(
            args.as_slice(),
            [arg] if arg == "--version" || arg == "-V" || arg == "--help" || arg == "-h"
        )
        || env::var_os("PHP_RS_COMPOSER_UPSTREAM").is_some();
    let (phar, runtime) = if let Some(path) = env::var_os("PHP_RS_COMPOSER_PHAR") {
        let path = fs::canonicalize(path)?;
        verify_phar(&path)?;
        (path, if upstream { None } else { Some(runtime_dir()?) })
    } else {
        let dir = runtime_dir()?;
        (composer_phar(&dir)?, Some(dir))
    };
    let bridge = if upstream {
        None
    } else {
        let dir = runtime
            .as_deref()
            .expect("bridge runtime cache is required");
        let hash = hex::encode(Sha256::digest(BRIDGE));
        let bridge = dir.join(format!("bridge-{hash}.php"));
        if !fs::read(&bridge).is_ok_and(|file| file == BRIDGE.as_bytes()) {
            write_atomic(dir, &bridge, BRIDGE.as_bytes())?;
        }
        Some(bridge)
    };

    let exec = |runtime: &OsStr| -> io::Result<ExitCode> {
        let mut command = Command::new(runtime);
        command.arg(bridge.as_deref().unwrap_or(&phar)).args(&args);
        if bridge.is_some() {
            command
                .env("PHP_RS_COMPOSER_PHAR", &phar)
                .env("PHP_RS_COMPOSER_BINARY", env::current_exe()?);
        }
        Err(command.exec())
    };

    if let Some(runtime) = env::var_os("PHP_RS_COMPOSER_PHP") {
        return exec(&runtime).map_err(Into::into);
    }
    match exec(OsStr::new("php")) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // Keep Zend as the default where installed. The PHAR can also run
            // on the built-in VM when no system PHP is available.
            exec(env::current_exe()?.as_os_str()).map_err(Into::into)
        }
        result => result.map_err(Into::into),
    }
}

fn composer_phar(dir: &Path) -> Result<PathBuf> {
    let path = dir.join(format!("composer-{VERSION}.phar"));
    let network_disabled =
        env::var_os("COMPOSER_DISABLE_NETWORK").is_some_and(|value| value != "" && value != "0");
    if cached_phar_is_ready(&path, network_disabled)? {
        return Ok(path);
    }

    // Only processes that need a download take the lock. Another process
    // may have published a verified PHAR while we were waiting.
    let lock = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(format!("composer-{VERSION}.lock")))?;
    lock.lock()?;
    if cached_phar_is_ready(&path, false)? {
        return Ok(path);
    }

    let mut temp = NamedTempFile::new_in(dir)?;
    let digest = {
        let mut request = Easy2::new(FileDownload {
            file: temp.as_file_mut(),
            digest: Sha256::new(),
            received: 0,
        });
        request.url(&format!(
            "https://getcomposer.org/download/{VERSION}/composer.phar"
        ))?;
        request.fail_on_error(true)?;
        request.connect_timeout(Duration::from_secs(15))?;
        request.timeout(Duration::from_secs(120))?;
        request.useragent(concat!("php-rs/", env!("CARGO_PKG_VERSION")))?;
        request.perform()?;
        let download = request.get_ref();
        if download.received != PHAR_SIZE {
            return Err(invalid_phar(&path).into());
        }
        download.digest.clone()
    };
    check_digest(&path, digest)?;
    temp.persist(&path)?;
    Ok(path)
}

fn cached_phar_is_ready(path: &Path, network_disabled: bool) -> Result<bool> {
    match verify_phar(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound && network_disabled => Err(format!(
            "Composer {VERSION} is not cached. Set PHP_RS_COMPOSER_PHAR to its official PHAR."
        )
        .into()),
        Err(error)
            if !network_disabled
                && matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidData
                ) =>
        {
            Ok(false)
        }
        Err(error) => Err(error.into()),
    }
}

fn runtime_dir() -> Result<PathBuf> {
    let root = env::var_os("XDG_CACHE_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .ok_or("set PHP_RS_COMPOSER_PHAR or configure a home directory")?;
    let path = root.join("php-rs").join("composer");
    if !path.is_absolute() {
        return Err("Composer runtime cache directory must be absolute".into());
    }
    // A warm cache already has private permissions. Avoid a mkdir and chmod
    // on every invocation, including when that directory is mounted read-only.
    if !fs::metadata(&path)
        .is_ok_and(|metadata| metadata.is_dir() && metadata.permissions().mode() & 0o7777 == 0o700)
    {
        fs::create_dir_all(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(path)
}

fn verify_phar(path: &Path) -> io::Result<()> {
    // Validate the opened file and avoid blocking if the pathname is a FIFO.
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Composer PHAR must be a regular file",
        ));
    }
    if metadata.len() != PHAR_SIZE {
        return Err(invalid_phar(path));
    }
    check_digest(path, sha256_reader(file.take(PHAR_SIZE + 1))?)
}

fn sha256_reader(mut input: impl Read) -> io::Result<Sha256> {
    let mut digest = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let len = input.read(&mut buffer)?;
        if len == 0 {
            break;
        }
        digest.update(&buffer[..len]);
    }
    Ok(digest)
}

fn check_digest(path: &Path, digest: Sha256) -> io::Result<()> {
    if hex::encode(digest.finalize()) == PHAR_SHA256 {
        return Ok(());
    }
    Err(invalid_phar(path))
}

fn invalid_phar(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "{} failed the Composer {VERSION} SHA-256 check",
            path.display()
        ),
    )
}

fn write_atomic(dir: &Path, path: &Path, bytes: &[u8]) -> Result<()> {
    let mut temp = NamedTempFile::new_in(dir)?;
    temp.write_all(bytes)?;
    temp.persist(path)?;
    Ok(())
}

struct FileDownload<'a> {
    file: &'a mut File,
    digest: Sha256,
    received: u64,
}

impl Handler for FileDownload<'_> {
    fn write(&mut self, data: &[u8]) -> std::result::Result<usize, WriteError> {
        let received = self.received + data.len() as u64;
        if received > PHAR_SIZE || self.file.write_all(data).is_err() {
            return Ok(0);
        }
        self.received = received;
        self.digest.update(data);
        Ok(data.len())
    }
}

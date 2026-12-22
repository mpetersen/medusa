mod ai;
mod atlassian;
mod config;
mod dates;
mod ical;
mod jira;
mod links;
mod log;
mod markdown;
mod meetings;
mod members;
mod paths;
mod people;
mod project;
mod server;
mod service;
mod slack;
mod store;
mod summaries;
mod todos;
mod trash;
mod update;
mod wiki;

use std::io::Write;

use anyhow::{Context, Result, bail};

use crate::config::Config;
use crate::paths::MedusaHome;

const USAGE: &str = "\
Medusa — keep an eye on many small projects at once.

Usage: medusa <command>

Commands:
  start       Start Medusa in the background
  stop        Stop the running Medusa instance
  update      Update to the latest release (--force: reinstall anyway)
  uninstall   Remove Medusa (your project files are kept)

Advanced:
  serve       Run the server in the foreground (used by the service manager)
  install     Set up ~/.medusa, auto-launch and PATH (used by install.sh)
  version     Print the version

Everything else is configured in the web UI.";

fn main() {
    if let Err(e) = real_main() {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn real_main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let home = MedusaHome::locate()?;
    match args.first().map(String::as_str) {
        Some("start") => start(&home),
        Some("stop") => {
            service::stop(&home)?;
            println!("Medusa stopped.");
            Ok(())
        }
        Some("uninstall") => uninstall(&home, args.iter().any(|a| a == "--yes" || a == "-y")),
        Some("serve") => serve(home),
        Some("install") => install(&home, args.iter().any(|a| a == "--no-start")),
        Some("update") => update(&home, args.iter().any(|a| a == "--force")),
        Some("version" | "--version" | "-V") => {
            println!("medusa {}", server::VERSION);
            Ok(())
        }
        None | Some("help" | "--help" | "-h") => {
            println!("{USAGE}");
            Ok(())
        }
        Some(other) => bail!("unknown command {other:?}\n\n{USAGE}"),
    }
}

fn url(home: &MedusaHome) -> Result<String> {
    Ok(format!("http://localhost:{}", Config::load(home)?.port))
}

fn start(home: &MedusaHome) -> Result<()> {
    service::start(home)?;
    println!("Medusa is running at {}", url(home)?);
    Ok(())
}

fn serve(home: MedusaHome) -> Result<()> {
    if let Some(pid) = service::running_pid(&home)
        && pid != std::process::id()
    {
        bail!("Medusa is already running (pid {pid})");
    }
    log::init(home.log_file());
    load_env_file(&home);
    let config = Config::load(&home)?;
    server::ensure_port_free(config.port)?;
    std::fs::create_dir_all(&home.root)
        .with_context(|| format!("creating {}", home.root.display()))?;
    paths::write_atomic(&home.pid_file(), std::process::id().to_string().as_bytes())?;

    let result = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting async runtime")?
        .block_on(server::run(home.clone()));

    let _ = std::fs::remove_file(home.pid_file());
    result
}

/// Loads `KEY=value` lines from `~/.medusa/medusa.env` without overriding
/// variables that are already set. Must run before any threads are spawned.
/// Checks for a newer release and runs the installer (like the first
/// installation: download `install.sh`, which replaces the binary and
/// restarts the service).
fn update(home: &MedusaHome, force: bool) -> Result<()> {
    let current = server::VERSION;
    println!("Medusa {current}: checking for updates…");
    let info = update::check(current, 0);
    if !info.error.is_empty() {
        if !force {
            bail!("{} (use --force to run the installer anyway)", info.error);
        }
        println!("Could not check ({}); updating anyway.", info.error);
    } else if !info.available && !force {
        println!("Medusa is up to date (latest release: {}).", info.latest);
        return Ok(());
    } else if info.available {
        println!("Updating to {}…", info.latest);
    } else {
        println!("Reinstalling {}…", info.latest);
    }
    update::run_in_terminal(home)
}

fn load_env_file(home: &MedusaHome) {
    for (key, value) in paths::read_env_file(&home.env_file()) {
        if std::env::var_os(&key).is_none() {
            // SAFETY: called from `serve` before the async runtime (or any
            // other thread) is started.
            unsafe { std::env::set_var(&key, value) };
        }
    }
}

fn install(home: &MedusaHome, no_start: bool) -> Result<()> {
    for dir in [
        home.bin_dir(),
        home.secrets_dir(),
        home.index_dir(),
        home.logs_dir(),
    ] {
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(home.secrets_dir(), std::fs::Permissions::from_mode(0o700))?;
    }
    let config = Config::load(home)?;
    if !home.config_file().exists() {
        config.save(home)?;
    }
    if !home.binary().exists() {
        bail!(
            "{} not found; install.sh places the binary there before running `medusa install`",
            home.binary().display()
        );
    }
    match service::create_path_link(home)? {
        Some(link) => println!("Linked {}", link.display()),
        None => println!(
            "Note: {} exists and was left alone; add {} to your PATH.",
            service::path_link()?.display(),
            home.bin_dir().display()
        ),
    }
    if service::manager() == service::Manager::None {
        println!("Note: no service manager found; Medusa will not launch on login.");
    } else {
        service::install(home, config.autostart)?;
        if config.autostart {
            println!("Medusa will launch automatically on login.");
        }
    }
    if !no_start {
        // Restart so an updated binary is picked up.
        service::stop(home)?;
        service::start(home)?;
        println!("Medusa is running at {}", url(home)?);
    }
    Ok(())
}

fn uninstall(home: &MedusaHome, yes: bool) -> Result<()> {
    let looks_like_medusa = home.config_file().exists() || home.binary().exists();
    if !looks_like_medusa {
        bail!(
            "{} does not look like a Medusa installation",
            home.root.display()
        );
    }
    if !yes {
        print!(
            "This removes Medusa, its configuration and secrets in {}.\n\
             Your project files are NOT deleted. Continue? [y/N] ",
            home.root.display()
        );
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim(), "y" | "Y" | "yes") {
            println!("Aborted.");
            return Ok(());
        }
    }
    service::stop(home)?;
    service::remove()?;
    service::remove_path_link(home)?;
    std::fs::remove_dir_all(&home.root)
        .with_context(|| format!("removing {}", home.root.display()))?;
    println!("Medusa has been uninstalled.");
    Ok(())
}

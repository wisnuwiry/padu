//! Extra accounts for Claude Code and Codex.
//!
//! A managed account is a config directory of its own, selected through
//! `CLAUDE_CONFIG_DIR` or `CODEX_HOME`. Only its credentials differ: session
//! history, skills and plugins link back to the default directory, so a task
//! resumes under whichever account is active.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context as _, anyhow, bail};
use padu_protocol::accounts::ProviderAccount;
use padu_protocol::model::ProviderKind;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const PROVIDERS: [ProviderKind; 2] = [ProviderKind::Claude, ProviderKind::Codex];

/// How one CLI lays out its config directory.
struct Layout {
    variable: &'static str,
    directory: &'static str,
    cli: &'static str,
    sign_in_arguments: &'static [&'static str],
    /// Session history: always shared, so resume works across accounts.
    history: &'static [&'static str],
    /// Shared when the default directory has them.
    shared: &'static [&'static str],
    /// Copied over whenever the default directory's file is newer.
    copied: &'static [&'static str],
}

const CLAUDE: Layout = Layout {
    variable: "CLAUDE_CONFIG_DIR",
    directory: ".claude",
    cli: "claude",
    sign_in_arguments: &["auth", "login"],
    history: &["projects"],
    shared: &[
        "file-history",
        "todos",
        "plans",
        "tasks",
        "skills",
        "agents",
        "commands",
        "plugins",
    ],
    copied: &["settings.json", "CLAUDE.md"],
};

const CODEX: Layout = Layout {
    variable: "CODEX_HOME",
    directory: ".codex",
    cli: "codex",
    sign_in_arguments: &["login"],
    history: &["sessions", "archived_sessions"],
    shared: &["skills", "prompts", "agents", "rules"],
    copied: &["config.toml", "AGENTS.md", "hooks.json"],
};

fn layout(provider: ProviderKind) -> anyhow::Result<&'static Layout> {
    match provider {
        ProviderKind::Claude => Ok(&CLAUDE),
        ProviderKind::Codex => Ok(&CODEX),
        _ => bail!(
            "{} does not support multiple accounts",
            provider.display_name()
        ),
    }
}

/// Directory overrides of the active accounts, applied to every child process.
static ACTIVE: RwLock<Vec<(&'static str, PathBuf)>> = RwLock::new(Vec::new());

pub(crate) fn environment() -> Vec<(&'static str, PathBuf)> {
    ACTIVE.read().clone()
}

/// The active managed account's directory, or `None` for the default one.
pub(crate) fn active_directory(provider: ProviderKind) -> Option<PathBuf> {
    let variable = layout(provider).ok()?.variable;
    ACTIVE
        .read()
        .iter()
        .find(|(candidate, _)| *candidate == variable)
        .map(|(_, directory)| directory.clone())
}

/// Where the CLIs keep their own login when no managed account is active.
pub struct DefaultDirectories {
    pub claude: PathBuf,
    /// Claude keeps its identity beside the config directory, not inside it,
    /// unless `CLAUDE_CONFIG_DIR` moves both.
    pub claude_identity: PathBuf,
    pub codex: PathBuf,
}

impl DefaultDirectories {
    pub fn detect() -> Self {
        let home = dirs::home_dir().unwrap_or_else(std::env::temp_dir);
        let exported = |variable| {
            std::env::var_os(variable)
                .filter(|value: &OsString| !value.is_empty())
                .map(PathBuf::from)
        };
        let claude_override = exported(CLAUDE.variable);
        Self {
            claude_identity: claude_override
                .as_ref()
                .unwrap_or(&home)
                .join(".claude.json"),
            claude: claude_override.unwrap_or_else(|| home.join(CLAUDE.directory)),
            codex: exported(CODEX.variable).unwrap_or_else(|| home.join(CODEX.directory)),
        }
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
struct Registry {
    accounts: Vec<Account>,
    active: HashMap<ProviderKind, Uuid>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Account {
    id: Uuid,
    provider: ProviderKind,
}

pub struct AccountStore {
    root: PathBuf,
    defaults: DefaultDirectories,
    registry: Mutex<Registry>,
    /// Bumped by each sign-in so it replaces one still waiting on a browser.
    sign_in_generation: AtomicU64,
}

impl AccountStore {
    pub fn open(root: PathBuf, defaults: DefaultDirectories) -> anyhow::Result<Self> {
        let path = root.join("accounts.json");
        let registry = match fs::read(&path) {
            // A damaged list must not stop the daemon: set it aside and start
            // over on the default login.
            Ok(bytes) => serde_json::from_slice(&bytes).or_else(|error| {
                let backup = root.join(format!("accounts.json.corrupt-{}", Uuid::new_v4()));
                fs::rename(&path, &backup)?;
                eprintln!(
                    "Padu moved an invalid account list to {}: {error}",
                    backup.display()
                );
                anyhow::Ok(Registry::default())
            })?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Registry::default(),
            Err(error) => return Err(error.into()),
        };
        Ok(Self {
            root,
            defaults,
            registry: Mutex::new(registry),
            sign_in_generation: AtomicU64::new(0),
        })
    }

    /// Make the active accounts apply to every process spawned from now on.
    pub fn publish(&self) {
        let registry = self.registry.lock().clone();
        let mut active = Vec::new();
        for (provider, id) in registry.active {
            let Ok(layout) = layout(provider) else {
                continue;
            };
            // A failed refresh keeps the account selected: falling back to the
            // default login would silently bill a different account.
            if let Err(error) = self.prepare(provider, id) {
                eprintln!("Padu could not refresh a {provider:?} account: {error:#}");
            }
            active.push((layout.variable, self.directory(id)));
        }
        *ACTIVE.write() = active;
    }

    pub fn list(&self) -> Vec<ProviderAccount> {
        let registry = self.registry.lock().clone();
        PROVIDERS
            .into_iter()
            .flat_map(|provider| {
                let active = registry.active.get(&provider).copied();
                std::iter::once(None)
                    .chain(
                        registry
                            .accounts
                            .iter()
                            .filter(move |account| account.provider == provider)
                            .map(|account| Some(account.id)),
                    )
                    .map(move |id| (provider, id, active == id))
            })
            .filter_map(|(provider, id, active)| self.describe(provider, id, active).ok())
            .collect()
    }

    pub fn add(&self, provider: ProviderKind) -> anyhow::Result<()> {
        let id = Uuid::new_v4();
        self.prepare(provider, id)?;
        self.update(|registry| {
            registry.accounts.push(Account { id, provider });
            Ok(())
        })
    }

    pub fn activate(&self, provider: ProviderKind, id: Option<Uuid>) -> anyhow::Result<()> {
        layout(provider)?;
        if let Some(id) = id {
            self.require(provider, id)?;
            self.prepare(provider, id)?;
        }
        self.update(|registry| {
            match id {
                Some(id) => registry.active.insert(provider, id),
                None => registry.active.remove(&provider),
            };
            Ok(())
        })
    }

    pub fn remove(&self, id: Uuid) -> anyhow::Result<()> {
        let directory = self.directory(id);
        self.update(|registry| {
            if !registry.accounts.iter().any(|account| account.id == id) {
                bail!("that account no longer exists");
            }
            // Running processes may still be writing into the active one.
            if registry.active.values().any(|active| *active == id) {
                bail!("switch to another account before removing this one");
            }
            // A pending sign-in would write into the deleted directory.
            self.sign_in_generation.fetch_add(1, Ordering::SeqCst);
            remove_account_directory(&directory)
                .with_context(|| format!("could not delete {}", directory.display()))?;
            registry.accounts.retain(|account| account.id != id);
            Ok(())
        })
    }

    /// Run the CLI's browser sign-in for one account and wait for it to exit.
    pub fn sign_in(
        &self,
        provider: ProviderKind,
        id: Option<Uuid>,
        binary: &Path,
    ) -> anyhow::Result<()> {
        let layout = layout(provider)?;
        // Target the account being signed in, not whichever one is active.
        let mut command = crate::command_env::command_without_accounts(binary);
        command.args(layout.sign_in_arguments);
        if let Some(id) = id {
            self.require(provider, id)?;
            self.prepare(provider, id)?;
            command.env(layout.variable, self.directory(id));
        }
        // Stdin stays open: the CLI also accepts a pasted code there and would
        // give up on an immediate end of file.
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let generation = self.sign_in_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let mut child = crate::command_env::spawn(&mut command)
            .with_context(|| format!("could not run {}", binary.display()))?;
        // Read on a thread so a chatty CLI cannot fill the pipe. A browser it
        // spawned can hold the pipe open, so never wait for the end of it.
        let (report, stderr) = std::sync::mpsc::channel();
        if let Some(stream) = child.stderr.take() {
            std::thread::spawn(move || {
                for line in io::BufReader::new(stream).lines().map_while(Result::ok) {
                    report.send(line).ok();
                }
            });
        }
        let started = Instant::now();
        loop {
            if let Some(status) = child.try_wait()? {
                if status.success() {
                    return Ok(());
                }
                let detail =
                    std::iter::from_fn(|| stderr.recv_timeout(Duration::from_millis(200)).ok())
                        .last()
                        .unwrap_or_default();
                return Err(anyhow!("sign-in did not finish ({status}) {detail}"));
            }
            let replaced = self.sign_in_generation.load(Ordering::SeqCst) != generation;
            if replaced || started.elapsed() > SIGN_IN_TIMEOUT {
                child.kill().ok();
                child.wait().ok();
                bail!("sign-in was cancelled");
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    pub fn is_active(&self, provider: ProviderKind, id: Option<Uuid>) -> bool {
        self.registry.lock().active.get(&provider).copied() == id
    }

    fn update(
        &self,
        change: impl FnOnce(&mut Registry) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let mut current = self.registry.lock();
        let mut next = current.clone();
        change(&mut next)?;
        fs::create_dir_all(&self.root)?;
        let temporary = self.root.join("accounts.json.tmp");
        fs::write(&temporary, serde_json::to_vec_pretty(&next)?)?;
        fs::rename(temporary, self.root.join("accounts.json"))?;
        *current = next;
        Ok(())
    }

    fn require(&self, provider: ProviderKind, id: Uuid) -> anyhow::Result<()> {
        self.registry
            .lock()
            .accounts
            .iter()
            .any(|account| account.id == id && account.provider == provider)
            .then_some(())
            .ok_or_else(|| anyhow!("that account no longer exists"))
    }

    fn directory(&self, id: Uuid) -> PathBuf {
        self.root.join(id.to_string())
    }

    fn default_directory(&self, provider: ProviderKind) -> &Path {
        match provider {
            ProviderKind::Claude => &self.defaults.claude,
            _ => &self.defaults.codex,
        }
    }

    /// Create the account directory and bring its shared entries up to date.
    /// Credentials are never linked or copied.
    fn prepare(&self, provider: ProviderKind, id: Uuid) -> anyhow::Result<()> {
        let layout = layout(provider)?;
        let source = self.default_directory(provider);
        let target = self.directory(id);
        fs::create_dir_all(&target)?;
        for name in layout.history {
            fs::create_dir_all(source.join(name))?;
        }
        for name in layout.history.iter().chain(layout.shared) {
            let (source, target) = (source.join(name), target.join(name));
            if source.is_dir() && fs::symlink_metadata(&target).is_err() {
                link_directory(&source, &target)
                    .with_context(|| format!("could not link {}", target.display()))?;
            }
        }
        for name in layout.copied {
            copy_if_newer(&source.join(name), &target.join(name))?;
        }
        Ok(())
    }

    fn describe(
        &self,
        provider: ProviderKind,
        id: Option<Uuid>,
        active: bool,
    ) -> anyhow::Result<ProviderAccount> {
        let layout = layout(provider)?;
        let managed = id.map(|id| self.directory(id));
        let directory = managed
            .as_deref()
            .unwrap_or_else(|| self.default_directory(provider));
        let (signed_in, email) = match provider {
            ProviderKind::Claude => {
                let identity = match &managed {
                    Some(directory) => directory.join(".claude.json"),
                    None => self.defaults.claude_identity.clone(),
                };
                let email = read_json(&identity).and_then(|value| {
                    value
                        .pointer("/oauthAccount/emailAddress")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                });
                // macOS keeps the token in the keychain, leaving the identity
                // as the only file that shows a login.
                let signed_in = email.is_some() || directory.join(".credentials.json").is_file();
                (signed_in, email)
            }
            _ => {
                let auth = directory.join("auth.json");
                let email =
                    read_json(&auth).and_then(|value| crate::usage::codex_account_label(&value));
                (auth.is_file(), email)
            }
        };
        Ok(ProviderAccount {
            id,
            provider,
            active,
            signed_in,
            email,
            sign_in_command: sign_in_command(layout, managed.as_deref()),
        })
    }
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn sign_in_command(layout: &Layout, directory: Option<&Path>) -> String {
    let command = format!("{} {}", layout.cli, layout.sign_in_arguments.join(" "));
    let Some(directory) = directory else {
        return command;
    };
    let directory = directory.to_string_lossy();
    if cfg!(windows) {
        let quoted = directory.replace('\'', "''");
        format!("$env:{}='{quoted}'; {command}", layout.variable)
    } else {
        let quoted = directory.replace('\'', r"'\''");
        format!("{}='{quoted}' {command}", layout.variable)
    }
}

fn copy_if_newer(source: &Path, target: &Path) -> io::Result<()> {
    if !source.is_file() {
        return Ok(());
    }
    let modified = |path: &Path| fs::metadata(path).and_then(|metadata| metadata.modified());
    if target.exists() && modified(target)? >= modified(source)? {
        return Ok(());
    }
    fs::copy(source, target).map(drop)
}

#[cfg(unix)]
fn link_directory(source: &Path, target: &Path) -> anyhow::Result<()> {
    Ok(std::os::unix::fs::symlink(source, target)?)
}

/// A junction, because Windows symlinks need Developer Mode or elevation.
#[cfg(windows)]
fn link_directory(source: &Path, target: &Path) -> anyhow::Result<()> {
    use std::os::windows::process::CommandExt as _;

    let mut command = crate::command_env::plain_command("cmd");
    command.raw_arg(format!(
        "/D /C mklink /J \"{}\" \"{}\"",
        target.display(),
        source.display()
    ));
    let output = crate::command_env::output(&mut command)?;
    if !output.status.success() {
        bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(())
}

/// Delete an account directory without reaching through its links into the
/// default directory: every link is detached before the tree is removed.
fn remove_account_directory(directory: &Path) -> io::Result<()> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let path = entry?.path();
        if fs::symlink_metadata(&path)?.file_type().is_symlink() {
            // A junction is removed as a directory, a Unix symlink as a file.
            fs::remove_dir(&path).or_else(|_| fs::remove_file(&path))?;
        }
    }
    fs::remove_dir_all(directory)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Sandbox {
        root: PathBuf,
    }

    impl Sandbox {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("padu accounts & {}", Uuid::new_v4()));
            let claude = root.join("home/.claude");
            fs::create_dir_all(claude.join("skills")).unwrap();
            fs::write(claude.join("skills/keep.md"), "skill").unwrap();
            fs::write(claude.join("settings.json"), "{}").unwrap();
            fs::write(claude.join(".credentials.json"), "secret").unwrap();
            Self { root }
        }

        fn store(&self) -> AccountStore {
            AccountStore::open(
                self.root.join("accounts"),
                DefaultDirectories {
                    claude: self.root.join("home/.claude"),
                    claude_identity: self.root.join("home/.claude.json"),
                    codex: self.root.join("home/.codex"),
                },
            )
            .unwrap()
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            remove_account_directory(&self.root).ok();
        }
    }

    fn managed(store: &AccountStore, provider: ProviderKind) -> ProviderAccount {
        store
            .list()
            .into_iter()
            .find(|account| account.provider == provider && account.id.is_some())
            .unwrap()
    }

    #[test]
    fn a_new_account_shares_history_but_not_credentials() {
        let sandbox = Sandbox::new();
        let store = sandbox.store();
        store.add(ProviderKind::Claude).unwrap();
        let account = managed(&store, ProviderKind::Claude);
        let directory = store.directory(account.id.unwrap());

        assert!(!account.signed_in);
        assert!(!directory.join(".credentials.json").exists());
        assert_eq!(
            fs::read_to_string(directory.join("settings.json")).unwrap(),
            "{}"
        );
        assert!(directory.join("skills/keep.md").is_file());
        // A transcript written under the account is visible to the default one.
        fs::write(directory.join("projects/session.jsonl"), "turn").unwrap();
        assert!(
            sandbox
                .root
                .join("home/.claude/projects/session.jsonl")
                .is_file()
        );
        assert!(account.sign_in_command.ends_with("claude auth login"));
    }

    #[test]
    fn removing_an_account_leaves_the_default_directory_intact() {
        let sandbox = Sandbox::new();
        let store = sandbox.store();
        store.add(ProviderKind::Claude).unwrap();
        let id = managed(&store, ProviderKind::Claude).id.unwrap();
        fs::write(store.directory(id).join("projects/session.jsonl"), "turn").unwrap();
        store.activate(ProviderKind::Claude, Some(id)).unwrap();
        assert!(store.remove(id).is_err(), "the active account is in use");
        store.activate(ProviderKind::Claude, None).unwrap();

        store.remove(id).unwrap();

        assert!(!store.directory(id).exists());
        let home = sandbox.root.join("home/.claude");
        assert!(home.join("projects/session.jsonl").is_file());
        assert!(home.join("skills/keep.md").is_file());
        assert!(home.join(".credentials.json").is_file());
        assert!(
            sandbox
                .store()
                .list()
                .iter()
                .all(|account| account.id.is_none())
        );
    }

    #[test]
    fn a_damaged_account_list_is_set_aside() {
        let sandbox = Sandbox::new();
        fs::create_dir_all(sandbox.root.join("accounts")).unwrap();
        fs::write(sandbox.root.join("accounts/accounts.json"), "{not json").unwrap();

        assert!(
            sandbox
                .store()
                .list()
                .iter()
                .all(|account| account.id.is_none())
        );
    }

    #[test]
    fn the_active_account_survives_a_restart_and_belongs_to_its_provider() {
        let sandbox = Sandbox::new();
        let store = sandbox.store();
        store.add(ProviderKind::Codex).unwrap();
        let id = managed(&store, ProviderKind::Codex).id.unwrap();

        assert!(store.activate(ProviderKind::Claude, Some(id)).is_err());
        assert!(store.activate(ProviderKind::Amp, None).is_err());
        store.activate(ProviderKind::Codex, Some(id)).unwrap();

        assert!(managed(&sandbox.store(), ProviderKind::Codex).active);
    }
}

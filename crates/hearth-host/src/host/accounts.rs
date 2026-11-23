//! People's accounts in a stopped guest's disk (slice 3, K-D1 B).
//!
//! The control plane sends, with every start, the people who may currently
//! reach the machine: a login name and a uid. Before the VM boots, this writes
//! into the mounted disk:
//!
//! - `/etc/passwd`, `/etc/group`, `/etc/shadow` (and `/etc/gshadow` if the
//!   guest has one): one account and one same-named group per person, marked
//!   `hearth-managed` in the GECOS field. No password: people log in with
//!   their five-minute certificate only. A NixOS disk that has never booted
//!   has none of these yet; they are created, and NixOS adds its own users at
//!   first activation.
//!   Managed names are removed from supplementary groups and group admins.
//! - `/etc/hearth/login-shell`: root-owned passwd-shell dispatcher. Every
//!   session enters no_new_privs before actual Bash or user startup; agents
//!   also receive a clean environment. Human Bash startup remains unchanged.
//! - `/home/<name>`, created once (mode 0700, owned by the person). An
//!   existing home is never changed.
//! - `/etc/ssh/hearth_principals/<name>`: the one certificate principal,
//!   `<machine>.<name>`, that logs in as this account. Root's principals file
//!   is removed: no certificate logs in as root.
//! - `/etc/sudoers.d/hearth`: removed, including legacy grants.
//! - `/root/.ssh/authorized_keys`: only the host's fixed poweroff command.
//! - `/etc/ssh/sshd_config.d/00-hearth-keys.conf`: root accepts forced commands
//!   only; personal key files cannot bypass certificates.
//!
//! An account Hearth made earlier for someone no longer on the list is
//! locked (no shell, expired, no principals file, no sudo); its home stays.
//! A user or group the guest already has under one of these names or ids,
//! but that Hearth did not make, is refused rather than overwritten.
//!
//! Every path is inside a disk the guest controls, so account files are read
//! only when they are regular files and are rewritten through
//! [`super::replace_file`], never through a link.

const MAX_ACCOUNT_FILE_BYTES: u64 = 1024 * 1024;
const MAX_ACCOUNT_ROWS: usize = 16_384;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use super::{real_dir, remove_entry, replace_file};
use crate::{Error, Result, bail};

/// The GECOS value that marks an account as Hearth's.
pub const MARKER: &str = "hearth-managed";
pub const MIN_UID: u32 = 2000;
pub const MAX_UID: u32 = 59_999;
pub const MAX_ACCOUNTS: usize = 256;

/// sshd must enter this dispatcher before any person-controlled shell startup.
pub const LOGIN_SHELL: &str = "/etc/hearth/login-shell";

/// Receipt contract: the fixed helper completed the unprivileged rewrite.
pub const POLICY: &str = "unprivileged-v1";

/// Names a guest image may already use for its own purposes.
pub const RESERVED: &[&str] = &[
    "root",
    "daemon",
    "bin",
    "sys",
    "sync",
    "games",
    "man",
    "lp",
    "mail",
    "news",
    "uucp",
    "proxy",
    "www-data",
    "backup",
    "list",
    "irc",
    "gnats",
    "nobody",
    "nogroup",
    "sshd",
    "messagebus",
    "syslog",
    "ubuntu",
    "admin",
    "sudo",
    "wheel",
    "users",
    "staff",
    "adm",
    "shadow",
    "utmp",
    "tty",
    "disk",
    "kmem",
    "dialout",
    "operator",
    "polkituser",
    "nscd",
    "dhcpcd",
    "hearth",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub name: String,
    pub uid: u32,
}

/// What a start wrote.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Applied {
    /// Required policy implemented by the completed account rewrite.
    pub policy: String,
    /// Accounts that may log in, in name order.
    pub active: Vec<String>,
    /// Accounts Hearth made earlier that are now locked, in name order.
    pub locked: Vec<String>,
    /// Homes this start created.
    pub homes_created: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuestOs {
    Ubuntu,
    NixOs,
}

impl GuestOs {
    pub fn from_image(os: &str) -> GuestOs {
        if os.eq_ignore_ascii_case("nixos") {
            GuestOs::NixOs
        } else {
            GuestOs::Ubuntu
        }
    }

    fn shell(self) -> &'static str {
        match self {
            GuestOs::Ubuntu => "/bin/bash",
            GuestOs::NixOs => "/run/current-system/sw/bin/bash",
        }
    }

    fn setpriv(self) -> &'static str {
        match self {
            GuestOs::Ubuntu => "/usr/bin/setpriv",
            GuestOs::NixOs => "/run/current-system/sw/bin/setpriv",
        }
    }

    fn systemctl(self) -> &'static str {
        match self {
            GuestOs::Ubuntu => "/usr/bin/systemctl",
            GuestOs::NixOs => "/run/current-system/sw/bin/systemctl",
        }
    }

    fn env(self) -> &'static str {
        match self {
            GuestOs::Ubuntu => "/usr/bin/env",
            GuestOs::NixOs => "/run/current-system/sw/bin/env",
        }
    }

    fn path(self) -> &'static str {
        match self {
            GuestOs::Ubuntu => "/usr/local/bin:/usr/bin:/bin",
            GuestOs::NixOs => "/run/current-system/sw/bin:/usr/bin:/bin",
        }
    }

    fn nologin(self) -> &'static str {
        match self {
            GuestOs::Ubuntu => "/usr/sbin/nologin",
            GuestOs::NixOs => "/run/current-system/sw/bin/nologin",
        }
    }
}

/// Where a guest records its proxy when the host proxies its egress. The
/// NixOS image's `hearth-net` writes it, as root, only when the kernel
/// command line carries [`crate::firecracker::EGRESS_BOOT_ARG`].
pub const EGRESS_ENV: &str = "/run/hearth/egress.env";

/// Bash that sets the array `egress` to the proxy variables when `path` is a
/// regular file whose first line is exactly a Hearth machine's proxy address,
/// `http://172.30.<n>.<n>:3128`. Anything else leaves `egress` empty, and the
/// command runs with no proxy, as on a host without egress.
///
/// Agent commands start from `env -i`, so this is the only way the proxy
/// reaches them; a variable set in the image would not.
pub fn egress_env(path: &str) -> String {
    format!(
        r##"egress=()
if [ -f {path} ] && [ ! -L {path} ]; then
    proxy=
    IFS= read -r proxy < {path} || true
    if [[ "$proxy" =~ ^http://172\.30\.[0-9]{{1,3}}\.[0-9]{{1,3}}:3128$ ]]; then
        egress=("http_proxy=$proxy" "https_proxy=$proxy" "HTTP_PROXY=$proxy" "HTTPS_PROXY=$proxy" \
            "no_proxy=localhost,127.0.0.1" "NO_PROXY=localhost,127.0.0.1")
    fi
fi
"##
    )
}

/// `-p` prevents Bash from importing functions or reading BASH_ENV before the
/// dispatcher can apply no_new_privs. SHELL names the actual Bash, not this file.
fn login_dispatcher(os: GuestOs) -> String {
    let shell = os.shell();
    let setpriv = os.setpriv();
    let env = os.env();
    let path = os.path();
    let egress = egress_env(EGRESS_ENV);
    format!(
        r##"#!{shell} -p
# Written by hearth-host. No person-controlled startup before admission.
if [ "${{SSH_ORIGINAL_COMMAND+x}}" = x ] || [[ "${{2-}}" = '# hearth-agent'* ]]; then
    [ -n "${{SSH_ORIGINAL_COMMAND-}}" ] || exit 126
{egress}    exec {setpriv} --no-new-privs -- {env} -i \
        HOME="$HOME" USER="$USER" LOGNAME="$LOGNAME" \
        SHELL={shell} PATH={path} "${{egress[@]}}" \
        {shell} --noprofile --norc -c "$SSH_ORIGINAL_COMMAND"
    exit 126
fi
# Human sessions keep ordinary shell startup, after privilege gains are denied.
export SHELL={shell}
if [ "$#" -eq 0 ]; then
    exec {setpriv} --no-new-privs -- {shell} --login
fi
exec {setpriv} --no-new-privs -- {shell} "$@"
"##
    )
}

/// The one certificate principal that logs in as `name` on `machine`. The
/// control plane signs certificates with exactly this string.
pub fn principal(machine: &str, name: &str) -> String {
    format!("{machine}.{name}")
}

pub fn validate(accounts: &[Account]) -> Result<()> {
    if accounts.len() > MAX_ACCOUNTS {
        bail!("at most {MAX_ACCOUNTS} accounts per machine");
    }
    let mut names = BTreeSet::new();
    let mut uids = BTreeSet::new();
    for a in accounts {
        if !valid_name(&a.name) {
            bail!("account name {:?} is not a valid login name", a.name);
        }
        if is_reserved(&a.name) {
            bail!("account name {:?} is reserved", a.name);
        }
        if !(MIN_UID..=MAX_UID).contains(&a.uid) {
            bail!(
                "uid {} for {} is outside {MIN_UID}..={MAX_UID}",
                a.uid,
                a.name
            );
        }
        if !names.insert(a.name.as_str()) {
            bail!("account {} is listed twice", a.name);
        }
        if !uids.insert(a.uid) {
            bail!("uid {} is listed twice", a.uid);
        }
    }
    Ok(())
}

pub fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c == '_')
        && name.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

pub fn is_reserved(name: &str) -> bool {
    RESERVED.contains(&name) || name.starts_with("nixbld") || name.starts_with("systemd-")
}

/// Owner changes go through the host's [`crate::sys::Sys::chown`], so tests run
/// without root.
pub type Chown<'a> = &'a dyn Fn(&Path, u32, u32) -> Result<()>;

/// Write `accounts` into the guest disk mounted at `root`.
pub fn apply(
    root: &Path,
    machine: &str,
    os: GuestOs,
    accounts: &[Account],
    operator: &str,
    chown: Chown,
) -> Result<Applied> {
    validate(accounts)?;
    crate::cert::validate_public_key(operator)?;
    let etc = real_dir(root, "etc")?;
    let desired: BTreeMap<&str, &Account> = accounts.iter().map(|a| (a.name.as_str(), a)).collect();
    let by_uid: BTreeMap<u32, &str> = accounts.iter().map(|a| (a.uid, a.name.as_str())).collect();

    // Read every file and make every check before writing anything, so a
    // refusal leaves the disk exactly as it was.
    // A NixOS disk that has never booted has no account files: its first
    // activation creates them and keeps the accounts written here
    // (`users.mutableUsers` in images/nixos/guest.nix).
    let first_boot =
        |name: &str, mode: u32| (os == GuestOs::NixOs).then(|| Table::new(etc.join(name), mode));
    let passwd = match Table::read(etc.join("passwd"))? {
        Some(table) => table,
        None => {
            first_boot("passwd", 0o644).ok_or_else(|| Error::msg("the guest has no /etc/passwd"))?
        }
    };
    let group = Table::read(etc.join("group"))?.or_else(|| first_boot("group", 0o644));
    let shadow = Table::read(etc.join("shadow"))?.or_else(|| first_boot("shadow", 0o600));
    let gshadow = Table::read(etc.join("gshadow"))?;
    let managed: BTreeSet<String> = passwd
        .rows
        .iter()
        .filter(|r| field(r, 4) == MARKER)
        .map(|r| field(r, 0).to_string())
        .collect();
    for name in &managed {
        if !valid_name(name) {
            bail!("guest account file contains invalid Hearth-managed name {name:?}");
        }
    }
    for row in &passwd.rows {
        let (name, ours) = (field(row, 0), field(row, 4) == MARKER);
        if desired.contains_key(name) && !ours {
            bail!("the guest already has a user {name} that Hearth did not make");
        }
        if let Some(other) = field(row, 2)
            .parse::<u32>()
            .ok()
            .and_then(|uid| by_uid.get(&uid))
            .filter(|other| **other != name)
        {
            bail!(
                "uid {} for {other} is already the guest's user {name}",
                field(row, 2)
            );
        }
    }
    // One same-named group per person, at gid = uid. A group Hearth made is
    // one named after an account Hearth made.
    for row in group.iter().flat_map(|g| &g.rows) {
        let name = field(row, 0);
        if desired.contains_key(name) && !managed.contains(name) {
            bail!("the guest already has a group {name} that Hearth did not make");
        }
        if let Some(other) = field(row, 2)
            .parse::<u32>()
            .ok()
            .and_then(|gid| by_uid.get(&gid))
            .filter(|other| **other != name)
        {
            bail!(
                "gid {} for {other} is already the guest's group {name}",
                field(row, 2)
            );
        }
    }
    let locked: Vec<String> = managed
        .iter()
        .filter(|n| !desired.contains_key(n.as_str()))
        .cloned()
        .collect();

    // Repair dispatcher ancestors without following links. Publish the owned
    // executable before pointing passwd at it; the guest is stopped throughout.
    let dispatcher_dir = real_dir(root, "etc/hearth")?;
    for directory in [root, etc.as_path(), dispatcher_dir.as_path()] {
        chown(directory, 0, 0)?;
        fs::set_permissions(directory, fs::Permissions::from_mode(0o755))?;
    }
    super::replace_file_before_commit(
        &dispatcher_dir.join("login-shell"),
        &login_dispatcher(os),
        0o755,
        |temporary| chown(temporary, 0, 0),
    )?;
    let managed: BTreeSet<String> = managed
        .into_iter()
        .chain(accounts.iter().map(|account| account.name.clone()))
        .collect();

    let mut rows: Vec<Vec<String>> = Vec::new();
    for row in &passwd.rows {
        if desired.contains_key(field(row, 0)) {
            continue;
        }
        let mut row = row.clone();
        if field(&row, 4) == MARKER && row.len() >= 7 {
            row[6] = os.nologin().to_string();
        }
        rows.push(row);
    }
    for a in accounts {
        rows.push(vec![
            a.name.clone(),
            "x".into(),
            a.uid.to_string(),
            a.uid.to_string(),
            MARKER.into(),
            format!("/home/{}", a.name),
            LOGIN_SHELL.into(),
        ]);
    }
    passwd.write(&rows, chown)?;

    if let Some(group) = &group {
        let mut rows = group.without(&desired);
        for a in accounts {
            let members = group
                .rows
                .iter()
                .find(|row| field(row, 0) == a.name)
                .map(|row| field(row, 3))
                .unwrap_or("");
            rows.push(vec![
                a.name.clone(),
                "x".into(),
                a.uid.to_string(),
                members.to_string(),
            ]);
        }
        remove_members(&mut rows, &[3], &managed);
        group.write(&rows, chown)?;
    }

    // No password for active accounts; locked and expired for the rest. The
    // last-change field stays empty so nothing forces a password change.
    if let Some(shadow) = &shadow {
        let mut rows = Vec::new();
        for row in shadow.without(&desired) {
            if locked.iter().any(|l| l == field(&row, 0)) {
                rows.push(shadow_row(field(&row, 0), "!*", "1"));
            } else {
                rows.push(row);
            }
        }
        for a in accounts {
            rows.push(shadow_row(&a.name, "*", ""));
        }
        shadow.write(&rows, chown)?;
    }
    if let Some(gshadow) = &gshadow {
        let mut rows = gshadow.without(&desired);
        for a in accounts {
            let existing = gshadow.rows.iter().find(|row| field(row, 0) == a.name);
            rows.push(vec![
                a.name.clone(),
                "!".into(),
                existing.map(|row| field(row, 2)).unwrap_or("").to_string(),
                existing.map(|row| field(row, 3)).unwrap_or("").to_string(),
            ]);
        }
        remove_members(&mut rows, &[2, 3], &managed);
        gshadow.write(&rows, chown)?;
    }

    let mut homes_created = Vec::new();
    let home_parent = real_dir(root, "home")?;
    fs::File::open(root)?.sync_all()?;
    for a in accounts {
        if create_home(&home_parent, a, chown)? {
            homes_created.push(a.name.clone());
        }
    }

    let principals = real_dir(root, "etc/ssh/hearth_principals")?;
    remove_entry(&principals.join("root"))?;
    for name in &locked {
        remove_entry(&principals.join(name))?;
    }
    for a in accounts {
        replace_file(
            &principals.join(&a.name),
            &format!("{}\n", principal(machine, &a.name)),
            0o644,
        )?;
    }

    write_shutdown_access(root, os, operator, chown)?;

    let sudoers_dir = real_dir(root, "etc/sudoers.d")?;
    remove_entry(&sudoers_dir.join("hearth"))?;
    fs::File::open(&sudoers_dir)?.sync_all()?;

    Ok(Applied {
        policy: POLICY.into(),
        active: desired.keys().map(|s| s.to_string()).collect(),
        locked,
        homes_created,
    })
}

/// The only root login: a host key forced to the image's pinned poweroff binary.
pub(crate) fn write_shutdown_access(
    root: &Path,
    os: GuestOs,
    operator: &str,
    chown: Chown,
) -> Result<()> {
    for relative in [
        "etc/ssh",
        "etc/ssh/hearth_principals",
        "etc/ssh/sshd_config.d",
    ] {
        let directory = real_dir(root, relative)?;
        chown(&directory, 0, 0)?;
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o755))?;
    }
    let root_home = real_dir(root, "root")?;
    let root_ssh = real_dir(root, "root/.ssh")?;
    for directory in [&root_home, &root_ssh] {
        chown(directory, 0, 0)?;
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
    }
    super::replace_file_before_commit(
        &root_ssh.join("authorized_keys"),
        &format!(
            "restrict,command=\"{} poweroff\" {}\n",
            os.systemctl(),
            operator.trim()
        ),
        0o600,
        |temporary| chown(temporary, 0, 0),
    )?;
    replace_file(
        &real_dir(root, "etc/ssh/sshd_config.d")?.join(super::SSHD_KEYS_DROPIN_NAME),
        super::SSHD_KEYS_DROPIN,
        0o644,
    )
}

/// Publish only a fully prepared home. A crash may leave a staging directory,
/// but retries never adopt it or change an established home.
fn create_home(parent: &Path, account: &Account, chown: Chown) -> Result<bool> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let home = parent.join(&account.name);
    match fs::symlink_metadata(&home) {
        Ok(meta) if meta.is_dir() => return Ok(false),
        Ok(meta) if meta.is_file() || meta.file_type().is_symlink() => {}
        Ok(_) => bail!("{} is neither a file nor a directory", home.display()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    let temporary = loop {
        let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let temporary = parent.join(format!(
            ".{}.hearth-{}-{n}.tmp",
            account.name,
            std::process::id()
        ));
        match fs::DirBuilder::new().mode(0o700).create(&temporary) {
            Ok(()) => break temporary,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.into()),
        }
    };
    let prepared = (|| {
        chown(&temporary, account.uid, account.uid)?;
        let directory = fs::File::open(&temporary)?;
        directory.set_permissions(fs::Permissions::from_mode(0o700))?;
        directory.sync_all()?;
        // The guest is stopped under the host lock. Remove only the checked
        // non-directory entry, never follow a link or traverse a guest tree.
        remove_entry(&home)?;
        fs::rename(&temporary, &home)?;
        fs::File::open(parent)?.sync_all()?;
        Ok(true)
    })();
    if prepared.is_err() {
        let _ = fs::remove_dir(&temporary);
    }
    prepared
}

/// Strip managed members and group administrators, preserving unrelated users.
fn remove_members(rows: &mut [Vec<String>], fields: &[usize], managed: &BTreeSet<String>) {
    for row in rows {
        for &index in fields {
            if let Some(members) = row.get_mut(index) {
                if !members.split(',').any(|name| managed.contains(name)) {
                    continue;
                }
                let mut retained = String::with_capacity(members.len());
                for name in members.split(',').filter(|name| !managed.contains(*name)) {
                    if !retained.is_empty() {
                        retained.push(',');
                    }
                    retained.push_str(name);
                }
                *members = retained;
            }
        }
    }
}

fn field(row: &[String], i: usize) -> &str {
    row.get(i).map(String::as_str).unwrap_or("")
}

fn shadow_row(name: &str, password: &str, expire: &str) -> Vec<String> {
    [name, password, "", "0", "99999", "7", "", expire, ""]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

/// A colon-separated account file, read only when it is a regular file.
struct Table {
    path: PathBuf,
    text: String,
    rows: Vec<Vec<String>>,
    mode: u32,
    uid: u32,
    gid: u32,
}

impl Table {
    /// A file the guest does not have yet, written as root's.
    fn new(path: PathBuf, mode: u32) -> Table {
        Table {
            path,
            text: String::new(),
            rows: Vec::new(),
            mode,
            uid: 0,
            gid: 0,
        }
    }

    fn read(path: PathBuf) -> Result<Option<Table>> {
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        if !meta.file_type().is_file() {
            bail!("{} is not a regular file", path.display());
        }
        let file = fs::File::open(&path)?;
        if file.metadata()?.len() > MAX_ACCOUNT_FILE_BYTES {
            bail!(
                "{} exceeds the {MAX_ACCOUNT_FILE_BYTES}-byte account file limit",
                path.display()
            );
        }
        let mut text = String::new();
        file.take(MAX_ACCOUNT_FILE_BYTES + 1)
            .read_to_string(&mut text)?;
        if text.len() as u64 > MAX_ACCOUNT_FILE_BYTES {
            bail!(
                "{} exceeds the {MAX_ACCOUNT_FILE_BYTES}-byte account file limit",
                path.display()
            );
        }
        let rows: Vec<Vec<String>> = text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| l.split(':').map(str::to_string).collect())
            .collect();
        if rows.len() > MAX_ACCOUNT_ROWS {
            bail!(
                "{} exceeds the {MAX_ACCOUNT_ROWS}-row account file limit",
                path.display()
            );
        }
        Ok(Some(Table {
            path,
            text,
            rows,
            mode: meta.mode() & 0o7777,
            uid: meta.uid(),
            gid: meta.gid(),
        }))
    }

    /// Every row except those for `desired` accounts, which are rewritten.
    fn without(&self, desired: &BTreeMap<&str, &Account>) -> Vec<Vec<String>> {
        self.rows
            .iter()
            .filter(|r| !desired.contains_key(field(r, 0)))
            .cloned()
            .collect()
    }

    fn write(&self, rows: &[Vec<String>], chown: Chown) -> Result<()> {
        let body: String = rows.iter().map(|r| format!("{}\n", r.join(":"))).collect();
        if body == self.text {
            return Ok(());
        }
        super::replace_file_before_commit(&self.path, &body, self.mode, |temporary| {
            chown(temporary, self.uid, self.gid)
        })?;
        Ok(())
    }
}

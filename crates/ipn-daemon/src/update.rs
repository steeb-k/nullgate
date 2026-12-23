//! Update check + "update now", on behalf of the unprivileged tray agent.
//!
//! The agent can't install anything (it runs as the user) and the daemon already
//! runs as root/SYSTEM, so the agent asks over IPC and nobody is prompted for a
//! password. Two deliberate limits on what that buys a local user:
//!
//! * **The check only reads.** It fetches the latest release tag and compares it
//!   to this binary's version. Nothing it returns is fed to an installer.
//! * **"Update now" starts the job that already exists** — the systemd unit, the
//!   scheduled task or the LaunchDaemon that the daily schedule runs. That job
//!   does its own download and its own verification, exactly as it does on its
//!   schedule.
//!   The request carries no arguments, so the most a caller can do is make the
//!   scheduled update happen sooner.
//!
//! The job is *started*, never run as a child of the daemon: the updater stops
//! the daemon partway through, and on systemd a child lives in the daemon's
//! cgroup and would be killed with it, leaving a half-applied update.

use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use ipn_ipc::{UpdateChannel, UpdateInfo};

/// Where releases are published. Overridable for testing, as in the updater
/// scripts; the daemon's environment belongs to root/SYSTEM, not to IPC clients.
const DEFAULT_REPO: &str = "steeb-k/nullgate";
const REPO_ENV: &str = "NULLGATE_BINARIES_REPO";

/// Covers connect + read. The agent is waiting on the answer, so fail well
/// before a person would give up on the menu click.
const HTTP_TIMEOUT: Duration = Duration::from_secs(15);

/// Compare the latest release against this binary.
pub(crate) async fn check() -> Result<UpdateInfo> {
    // ureq is blocking; keep it off the runtime's worker threads.
    let tag = tokio::task::spawn_blocking(fetch_latest_tag)
        .await
        .map_err(|e| anyhow!("update check task failed: {e}"))??;
    let installed = env!("CARGO_PKG_VERSION");
    let (channel, hint) = install_channel();
    Ok(describe(installed, &tag, channel, hint))
}

/// Start the platform's update job and return without waiting for it.
pub(crate) async fn start() -> Result<()> {
    let (channel, hint) = install_channel();
    match channel {
        UpdateChannel::SelfManaged => {}
        UpdateChannel::PackageManager => bail!(
            "Nullgate was installed as a system package, so it is updated by the package manager. {}",
            hint.unwrap_or_default()
        ),
        UpdateChannel::Unknown => bail!(
            "This copy of Nullgate was not set up by its installer, so there is no update job to run."
        ),
    }
    tokio::task::spawn_blocking(start_update_job)
        .await
        .map_err(|e| anyhow!("update task failed: {e}"))?
}

/// Build the reply from the two versions. Split out so it can be tested without
/// a network.
fn describe(
    installed: &str,
    tag: &str,
    channel: UpdateChannel,
    hint: Option<String>,
) -> UpdateInfo {
    let latest = parse_version(tag).map(|_| tag.trim().trim_start_matches('v').to_string());
    UpdateInfo {
        installed: installed.to_string(),
        available: is_newer(tag, installed),
        latest,
        channel,
        hint,
    }
}

/// `owner/name`, or the default if the override isn't shaped like one. It goes
/// into a URL, so anything else is refused rather than escaped.
fn release_repo() -> String {
    std::env::var(REPO_ENV)
        .ok()
        .filter(|r| valid_repo(r))
        .unwrap_or_else(|| DEFAULT_REPO.to_string())
}

fn valid_repo(repo: &str) -> bool {
    let ok = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    matches!(repo.split_once('/'), Some((owner, name)) if ok(owner) && ok(name))
}

/// Blocking: GET the latest release and return its tag.
fn fetch_latest_tag() -> Result<String> {
    let url = format!("https://api.github.com/repos/{}/releases/latest", release_repo());
    let agent = ureq::AgentBuilder::new()
        .timeout(HTTP_TIMEOUT)
        // GitHub's API rejects requests with no User-Agent.
        .user_agent(concat!("nullgate-daemon/", env!("CARGO_PKG_VERSION")))
        .build();
    let body = agent
        .get(&url)
        .set("Accept", "application/vnd.github+json")
        .call()
        // ureq's error already says which of DNS / connect / HTTP status it was.
        .map_err(|e| anyhow!("could not reach the release server: {e}"))?
        .into_string()
        .context("could not read the release server's answer")?;
    tag_from_release_json(&body)
}

/// Pull `tag_name` out of a GitHub release object.
fn tag_from_release_json(body: &str) -> Result<String> {
    let v: serde_json::Value =
        serde_json::from_str(body).context("the release server's answer was not JSON")?;
    v.get("tag_name")
        .and_then(|t| t.as_str())
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .ok_or_else(|| anyhow!("the latest release has no tag"))
}

/// `v1.2.3` / `1.2.3` → `[1, 2, 3]`. `None` for anything that isn't dotted
/// numbers, which includes every pre-release (`1.2.3-test1`): a pre-release is
/// never offered as an update.
fn parse_version(s: &str) -> Option<Vec<u64>> {
    let s = s.trim();
    let s = s.strip_prefix('v').or_else(|| s.strip_prefix('V')).unwrap_or(s);
    if s.is_empty() {
        return None;
    }
    s.split('.')
        .map(|part| {
            // `u64::from_str` accepts a leading `+`; a version component doesn't.
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            part.parse::<u64>().ok()
        })
        .collect()
}

/// Is `candidate` a strictly newer version than `installed`? Compared number by
/// number (so 0.10.0 > 0.9.0), with missing components read as zero. `false`
/// whenever either side isn't a plain version.
fn is_newer(candidate: &str, installed: &str) -> bool {
    let (Some(c), Some(i)) = (parse_version(candidate), parse_version(installed)) else {
        return false;
    };
    let len = c.len().max(i.len());
    let at = |v: &[u64], n: usize| v.get(n).copied().unwrap_or(0);
    for n in 0..len {
        match at(&c, n).cmp(&at(&i, n)) {
            std::cmp::Ordering::Greater => return true,
            std::cmp::Ordering::Less => return false,
            std::cmp::Ordering::Equal => {}
        }
    }
    false
}

// ----------------------------------------------------------------------------
// Linux
// ----------------------------------------------------------------------------

/// The tarball install's oneshot unit (`nullgatectl --update` as root). Present
/// whether or not the daily timer was enabled at install time.
#[cfg(target_os = "linux")]
const LINUX_UPDATE_UNIT: &str = "nullgate-update.service";

#[cfg(target_os = "linux")]
fn install_channel() -> (UpdateChannel, Option<String>) {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    // The same rule as `pkg_managed` in packaging/linux/nullgatectl: a packaged
    // daemon under /usr and no tarball copy under /usr/local.
    let packaged = std::fs::metadata("/usr/bin/nullgate-daemon")
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false);
    let tarball = Path::new("/usr/local/bin/nullgate-daemon").exists();
    if packaged && !tarball {
        return (UpdateChannel::PackageManager, Some(package_manager_hint()));
    }
    if tarball && Path::new("/etc/systemd/system").join(LINUX_UPDATE_UNIT).exists() {
        return (UpdateChannel::SelfManaged, None);
    }
    (UpdateChannel::Unknown, None)
}

/// The command for whichever package manager this system has, in the order
/// `nullgatectl` checks them.
#[cfg(target_os = "linux")]
fn package_manager_hint() -> String {
    let has = |tool: &str| {
        ["/usr/bin", "/bin", "/usr/sbin"]
            .iter()
            .any(|dir| std::path::Path::new(dir).join(tool).exists())
    };
    let cmd = if has("pacman") {
        "sudo pacman -Syu"
    } else if has("apt-get") {
        "sudo apt update && sudo apt upgrade"
    } else if has("dnf") {
        "sudo dnf upgrade"
    } else if has("zypper") {
        "sudo zypper update"
    } else {
        return "Update it with your system's package manager.".to_string();
    };
    format!("Update it with: {cmd}")
}

#[cfg(target_os = "linux")]
fn start_update_job() -> Result<()> {
    // `--no-block` queues the start job and returns; without it systemctl would
    // wait for the oneshot to finish, and the oneshot restarts this daemon.
    run_job_command(
        std::process::Command::new("systemctl").args(["start", "--no-block", LINUX_UPDATE_UNIT]),
        "systemctl",
    )
}

// ----------------------------------------------------------------------------
// Windows
// ----------------------------------------------------------------------------

/// The scheduled task the MSI registers (`nullgate-update.ps1 -RegisterTask`).
#[cfg(windows)]
const WINDOWS_UPDATE_TASK: &str = "NullgateUpdate";

#[cfg(windows)]
fn install_channel() -> (UpdateChannel, Option<String>) {
    // The MSI puts the updater script next to the daemon; a development build
    // has no such neighbor and no task to run.
    let installed = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("nullgate-update.ps1")))
        .is_some_and(|script| script.exists());
    if installed {
        (UpdateChannel::SelfManaged, None)
    } else {
        (UpdateChannel::Unknown, None)
    }
}

#[cfg(windows)]
fn start_update_job() -> Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    // Name schtasks by full path: this process is SYSTEM and should not resolve
    // a program through a search path.
    let system_root = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
    let schtasks = system_root.join("System32").join("schtasks.exe");
    // `/Run` asks the Task Scheduler to start the task and returns at once.
    run_job_command(
        std::process::Command::new(schtasks)
            .args(["/Run", "/TN", WINDOWS_UPDATE_TASK])
            .creation_flags(CREATE_NO_WINDOW),
        "schtasks",
    )
}

// ----------------------------------------------------------------------------
// macOS
// ----------------------------------------------------------------------------

/// Label of the update LaunchDaemon
/// (packaging/macos/io.github.steeb_k.Nullgate.update.plist).
#[cfg(target_os = "macos")]
const MACOS_UPDATE_LABEL: &str = "io.github.steeb_k.Nullgate.update";

#[cfg(target_os = "macos")]
fn install_channel() -> (UpdateChannel, Option<String>) {
    let plist = format!("/Library/LaunchDaemons/{MACOS_UPDATE_LABEL}.plist");
    if std::path::Path::new(&plist).exists() {
        (UpdateChannel::SelfManaged, None)
    } else {
        (UpdateChannel::Unknown, None)
    }
}

#[cfg(target_os = "macos")]
fn start_update_job() -> Result<()> {
    // `kickstart` (without `-k`) runs the loaded job now and returns; if a run is
    // already in progress it leaves that run alone.
    run_job_command(
        std::process::Command::new("/bin/launchctl")
            .args(["kickstart", &format!("system/{MACOS_UPDATE_LABEL}")]),
        "launchctl",
    )
    .context("the update job is not loaded; run `sudo nullgatectl --update` instead")
}

// ----------------------------------------------------------------------------
// Anything else
// ----------------------------------------------------------------------------

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
fn install_channel() -> (UpdateChannel, Option<String>) {
    (UpdateChannel::Unknown, None)
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
fn start_update_job() -> Result<()> {
    bail!("updating from the app is not supported on this platform")
}

/// Run a "start the job" command to completion. These all return as soon as the
/// service manager has accepted the request, not when the update is done.
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
fn run_job_command(cmd: &mut std::process::Command, name: &str) -> Result<()> {
    let out = cmd
        .stdin(std::process::Stdio::null())
        .output()
        .with_context(|| format!("could not run {name}"))?;
    if out.status.success() {
        tracing::info!("update job started on request");
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let detail = if stderr.trim().is_empty() { stdout.trim() } else { stderr.trim() };
    bail!("could not start the update job ({name}: {detail})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_versions_with_or_without_v() {
        assert_eq!(parse_version("v0.7.1"), Some(vec![0, 7, 1]));
        assert_eq!(parse_version("0.7.1"), Some(vec![0, 7, 1]));
        assert_eq!(parse_version(" v1.20.300\n"), Some(vec![1, 20, 300]));
        assert_eq!(parse_version("2"), Some(vec![2]));
    }

    #[test]
    fn rejects_prereleases_and_junk() {
        for bad in ["", "v", "v0.8.0-test1", "0.8.0-rc.1", "0.8.0+build", "1..2", "1.2.", "latest", "1.+2.3", "v-1.0.0"] {
            assert_eq!(parse_version(bad), None, "{bad:?} should not parse");
        }
    }

    #[test]
    fn compares_numerically_not_as_strings() {
        // The case a string compare gets wrong.
        assert!(is_newer("v0.10.0", "0.9.0"));
        assert!(!is_newer("v0.9.0", "0.10.0"));
        assert!(is_newer("0.7.10", "0.7.9"));
        assert!(is_newer("1.0.0", "0.99.99"));
    }

    #[test]
    fn equal_and_older_are_not_newer() {
        assert!(!is_newer("v0.7.1", "0.7.1"));
        assert!(!is_newer("v0.7.0", "0.7.1"));
        assert!(!is_newer("v0.6.9", "0.7.1"));
    }

    #[test]
    fn missing_components_read_as_zero() {
        assert!(!is_newer("v1.0", "1.0.0"));
        assert!(!is_newer("v1.0.0", "1.0"));
        assert!(is_newer("v1.0.1", "1.0"));
        assert!(is_newer("v1.1", "1.0.5"));
    }

    #[test]
    fn a_prerelease_tag_is_never_newer() {
        assert!(!is_newer("v9.9.9-test1", "0.7.1"));
        // Nor is anything newer than an installed build we can't read.
        assert!(!is_newer("v9.9.9", "0.7.1-test1"));
    }

    #[test]
    fn reads_the_tag_from_a_release_object() {
        let body = r#"{"url":"https://example.invalid","tag_name":"v0.8.0","draft":false,"assets":[]}"#;
        assert_eq!(tag_from_release_json(body).unwrap(), "v0.8.0");
    }

    #[test]
    fn a_release_without_a_usable_tag_is_an_error() {
        assert!(tag_from_release_json(r#"{"message":"Not Found"}"#).is_err());
        assert!(tag_from_release_json(r#"{"tag_name":""}"#).is_err());
        assert!(tag_from_release_json(r#"{"tag_name":7}"#).is_err());
        assert!(tag_from_release_json("<html>rate limited</html>").is_err());
    }

    #[test]
    fn describe_reports_an_available_update() {
        let info = describe("0.7.1", "v0.8.0", UpdateChannel::SelfManaged, None);
        assert_eq!(info.installed, "0.7.1");
        assert_eq!(info.latest.as_deref(), Some("0.8.0"));
        assert!(info.available);
    }

    #[test]
    fn describe_reports_up_to_date_and_hides_prerelease_tags() {
        let same = describe("0.7.1", "v0.7.1", UpdateChannel::SelfManaged, None);
        assert_eq!(same.latest.as_deref(), Some("0.7.1"));
        assert!(!same.available);

        let pre = describe("0.7.1", "v0.8.0-test2", UpdateChannel::Unknown, None);
        assert_eq!(pre.latest, None);
        assert!(!pre.available);
    }

    #[test]
    fn repo_override_must_look_like_owner_slash_name() {
        assert!(valid_repo("steeb-k/nullgate"));
        assert!(valid_repo("some_org/repo.name"));
        for bad in ["", "nullgate", "a/b/c", "/b", "a/", "a/..", "a b/c", "a/b?x=1", "a/b#c"] {
            assert!(!valid_repo(bad), "{bad:?} should be refused");
        }
    }
}

// Process supervision needs raw syscalls: setpgid in pre_exec so the
// child leads its own process group, and waitid/killpg to reap it and
// its descendants, or a job object on Windows. There is no safe std
// equivalent, so the workspace unsafe_code lint is turned off for this
// module only.
#![allow(unsafe_code)]

mod capture;
mod group;
pub mod srt;

use crate::tools::ToolError;
use capture::{capture_stream, render_capture};
pub(crate) use group::{die_terminated, shell, terminated, watch_termination, ProcessGroup};
pub use srt::{SandboxMode, SrtStatus};
use std::collections::HashSet;
#[cfg(unix)]
use std::io;
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

pub type CancelToken = Arc<AtomicBool>;

pub fn cancel_token() -> CancelToken {
    Arc::new(AtomicBool::new(false))
}

pub struct Sandbox {
    repo_root: PathBuf,
    cancel: CancelToken,
    timeout: Duration,
    output_cap: usize,
    reader_finalize_delay: Duration,
    /// Which OS-level sandbox the command runs under. `Off` is today's
    /// behavior and the default; any other mode wraps the command in `srt`.
    /// Set by the surface that resolved it, never by the model.
    mode: SandboxMode,
    /// Secret snapshot, taken lazily on the first `run` and reused for the
    /// sandbox's lifetime. Per instance rather than process-wide so tests
    /// that mutate the environment before building a sandbox stay honest.
    secrets: OnceLock<Arc<Vec<Vec<u8>>>>,
    /// Whether `srt` and its dependencies are present, probed once and
    /// reused for the sandbox's lifetime the way `secrets` is. Only ever
    /// consulted when `mode` is not `Off`.
    srt_status: OnceLock<SrtStatus>,
}

#[derive(Debug)]
pub struct CommandOutput {
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    pub cancelled: bool,
}

impl CommandOutput {
    pub fn render(&self) -> String {
        format!(
            "exit_status: {}\ntimed_out: {}\ncancelled: {}\nstdout:\n{}\nstderr:\n{}",
            self.status
                .map(|n| n.to_string())
                .unwrap_or_else(|| "signal".into()),
            self.timed_out,
            self.cancelled,
            self.stdout,
            self.stderr
        )
    }
}

impl Sandbox {
    pub fn new(repo_root: PathBuf, cancel: CancelToken) -> Self {
        let repo_root = shell_dir(repo_root.canonicalize().unwrap_or(repo_root));
        Self {
            repo_root,
            cancel,
            timeout: Self::DEFAULT_TIMEOUT,
            output_cap: crate::tools::RUN_COMMAND_OUTPUT_CAP,
            reader_finalize_delay: Duration::ZERO,
            mode: SandboxMode::Off,
            secrets: OnceLock::new(),
            srt_status: OnceLock::new(),
        }
    }

    /// Run every command under `mode`. The surface resolves the mode from the
    /// flag, the environment, the flavor and the saved settings; the model
    /// never sets it. `Off` is the default and leaves `run` exactly as it was.
    pub fn with_mode(mut self, mode: SandboxMode) -> Self {
        self.mode = mode;
        self
    }

    /// The mode this sandbox runs commands under.
    pub fn mode(&self) -> SandboxMode {
        self.mode
    }

    /// Set the mode on an already-built sandbox, for callers that hold one by
    /// `&mut` (the tool `Context` does).
    pub fn set_mode(&mut self, mode: SandboxMode) {
        self.mode = mode;
    }

    #[cfg(test)]
    fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    #[cfg(test)]
    fn with_output_cap(mut self, cap: usize) -> Self {
        self.output_cap = cap;
        self
    }

    #[cfg(test)]
    fn with_reader_finalize_delay(mut self, delay: Duration) -> Self {
        self.reader_finalize_delay = delay;
        self
    }

    pub fn run(&self, command: &str) -> Result<CommandOutput, ToolError> {
        self.run_for(command, None)
    }

    /// How long a command runs when the call gives no timeout.
    pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);

    /// The longest a model may ask one command to run for. Cancel still ends
    /// it sooner; this only bounds a forgotten one.
    pub const MAX_TIMEOUT: Duration = Duration::from_secs(600);

    /// `run`, with the model's own deadline in place of the default when it
    /// gave one, held between one second and `MAX_TIMEOUT`.
    pub fn run_for(
        &self,
        command: &str,
        timeout: Option<Duration>,
    ) -> Result<CommandOutput, ToolError> {
        let deadline = timeout
            .map(|t| t.clamp(Duration::from_secs(1), Self::MAX_TIMEOUT))
            .unwrap_or(self.timeout);
        let secrets = self
            .secrets
            .get_or_init(|| Arc::new(secret_values()))
            .clone();
        // Hold the generated `srt` settings file for the whole run; it is
        // removed when this guard drops.
        let (mut cmd, settings) = self.shell_command(command)?;
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        ProcessGroup::prepare(&mut cmd);
        let mut child = cmd
            .spawn()
            .map_err(|e| ToolError::new(format!("spawn: {e}")))?;
        let group = match ProcessGroup::adopt(&child) {
            Ok(group) => group,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(ToolError::new(format!("adopt process group: {e}")));
            }
        };
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| ToolError::new("stdout pipe unavailable"))?;
        let mut stderr = child
            .stderr
            .take()
            .ok_or_else(|| ToolError::new("stderr pipe unavailable"))?;
        let stdout_probe = probe(&stdout)?;
        let stderr_probe = probe(&stderr)?;
        let output_cap = self.output_cap;
        let finalize_delay = self.reader_finalize_delay;
        let stdout_eof = Arc::new(AtomicBool::new(false));
        let stderr_eof = Arc::new(AtomicBool::new(false));
        let stdout_secrets = secrets.clone();
        let stdout_eof_reader = stdout_eof.clone();
        let out_reader = thread::spawn(move || {
            capture_stream(
                &mut stdout,
                output_cap,
                stdout_secrets,
                stdout_eof_reader,
                finalize_delay,
            )
        });
        let stderr_eof_reader = stderr_eof.clone();
        let err_reader = thread::spawn(move || {
            capture_stream(
                &mut stderr,
                output_cap,
                secrets,
                stderr_eof_reader,
                finalize_delay,
            )
        });
        let started = Instant::now();
        let (status, timed_out, cancelled) = loop {
            if child_exited(&mut child)? {
                let pipes_closed = stream_closed(&stdout_eof, &stdout_probe)?
                    && stream_closed(&stderr_eof, &stderr_probe)?;
                let kill_result = if pipes_closed { Ok(()) } else { group.kill() };
                let status = child
                    .wait()
                    .map_err(|e| ToolError::new(format!("reap: {e}")))?;
                kill_result.map_err(|e| ToolError::new(format!("kill process group: {e}")))?;
                break (status.code(), false, false);
            }
            let cancelled = self.cancel.load(Ordering::SeqCst);
            let timed_out = started.elapsed() >= deadline;
            if cancelled || timed_out {
                let kill_result = group.kill();
                if let Err(error) = kill_result {
                    child.try_wait().map_err(|e| {
                        ToolError::new(format!("check child after failed kill: {e}"))
                    })?;
                    return Err(ToolError::new(format!("kill process group: {error}")));
                }
                let status = child
                    .wait()
                    .map_err(|e| ToolError::new(format!("reap: {e}")))?;
                break (status.code(), timed_out, cancelled);
            }
            thread::sleep(Duration::from_millis(20));
        };
        let stdout = out_reader
            .join()
            .map_err(|_| ToolError::new("stdout reader panicked"))?
            .map_err(|e| ToolError::new(format!("read stdout: {e}")))?;
        let stderr = err_reader
            .join()
            .map_err(|_| ToolError::new("stderr reader panicked"))?
            .map_err(|e| ToolError::new(format!("read stderr: {e}")))?;
        // Drop the settings file now that the command is reaped. Named so it
        // is obvious the lifetime was deliberate and not an unused binding.
        drop(settings);
        let mut stderr = render_capture(&stderr, self.output_cap);
        // A sandbox refusal reads as a filesystem or network error from the
        // command's point of view. When the command failed under a mode,
        // name the rule that most likely fired so the model can correct the
        // command rather than retry the same shape (ADR 0095).
        if !self.mode.is_off() && status != Some(0) && !timed_out && !cancelled {
            if let Some(denial) = srt::denial_from_output(self.mode, &stderr) {
                stderr = format!("{denial}\n{stderr}");
            }
        }
        Ok(CommandOutput {
            status,
            stdout: render_capture(&stdout, self.output_cap),
            stderr,
            timed_out,
            cancelled,
        })
    }

    /// The command that runs `command` at the repository root, and the `srt`
    /// settings file it reads when there is one.
    ///
    /// The one place a shell command is built, so the waited-for path and the
    /// background path cannot disagree about the sandbox. `Off` runs the shell
    /// directly exactly as before. Any other mode wraps it as `srt --settings
    /// <file> -- <shell> -c <cmd>`, and a mode whose tools are missing refuses
    /// here, loudly, and never falls back to running unsandboxed. The caller
    /// keeps the returned guard for as long as the process may read the file.
    fn shell_command(&self, command: &str) -> Result<(Command, Option<SettingsFile>), ToolError> {
        let shell = shell().map_err(|e| ToolError::new(format!("spawn: {e}")))?;
        let settings = self.srt_settings()?;
        let mut cmd = match &settings {
            Some(settings) => {
                let mut cmd = Command::new(srt::SRT_BIN);
                cmd.args(srt::wrap(settings.path(), &shell, command));
                cmd
            }
            None => {
                let mut cmd = Command::new(&shell);
                cmd.arg("-c").arg(command);
                cmd
            }
        };
        cmd.current_dir(&self.repo_root);
        Ok((cmd, settings))
    }

    /// Start `command` and return without waiting for it, under the same
    /// mode as `run`.
    ///
    /// A background process is a shell command like any other, so it gets the
    /// same wall: wrapped in `srt` under a mode, refused when the mode cannot
    /// run. It used to be spawned as a bare shell whatever the mode was, which
    /// let a model step around `--sandbox` by asking for a background process.
    /// Its output is discarded, as it always was.
    pub(crate) fn spawn_background(
        &self,
        command: &str,
    ) -> Result<(Child, BackgroundGroup), ToolError> {
        let (mut cmd, settings) = self.shell_command(command)?;
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
        ProcessGroup::prepare(&mut cmd);
        let mut child = cmd
            .spawn()
            .map_err(|e| ToolError::new(format!("spawn: {e}")))?;
        match ProcessGroup::adopt(&child) {
            Ok(group) => Ok((
                child,
                BackgroundGroup {
                    group,
                    _settings: settings,
                },
            )),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(ToolError::new(format!("adopt process group: {e}")))
            }
        }
    }

    /// The `srt` settings file for this run, or `None` when the mode is
    /// `Off`. Refuses loudly when a mode is on but `srt` or a dependency is
    /// missing: the one thing this must never do is run a command that asked
    /// for a sandbox without one.
    fn srt_settings(&self) -> Result<Option<SettingsFile>, ToolError> {
        if self.mode.is_off() {
            return Ok(None);
        }
        let status = self.srt_status.get_or_init(srt::detect);
        if !status.usable() {
            return Err(ToolError::new(format!(
                "sandbox mode {} was requested but cannot run: {}. Install the missing \
                 tools, or set the sandbox to off.",
                self.mode,
                status.detail()
            )));
        }
        let json = srt::settings_json(self.mode, &self.repo_root)
            .ok_or_else(|| ToolError::new("sandbox: no settings for an active mode"))?;
        SettingsFile::write(&json).map(Some)
    }
}

/// The group a background process leads, and the `srt` settings file it was
/// started with. The file lives exactly as long as this does, so `srt` can
/// read it for as long as the process runs and it is removed afterwards.
pub(crate) struct BackgroundGroup {
    group: ProcessGroup,
    _settings: Option<SettingsFile>,
}

impl BackgroundGroup {
    /// Kill every process still in the group.
    pub(crate) fn kill(&self) -> std::io::Result<()> {
        self.group.kill()
    }
}

/// A generated `srt` settings file, removed when dropped. Written under the
/// system temp directory with a unique name per run, so two commands running
/// at once never share one.
struct SettingsFile {
    path: PathBuf,
}

impl SettingsFile {
    fn write(json: &serde_json::Value) -> Result<SettingsFile, ToolError> {
        use std::sync::atomic::AtomicU64;
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "zorp-srt-{}-{nanos}-{seq}.json",
            std::process::id()
        ));
        let body = serde_json::to_vec(json)
            .map_err(|e| ToolError::new(format!("sandbox settings: {e}")))?;
        std::fs::write(&path, body)
            .map_err(|e| ToolError::new(format!("sandbox settings: {e}")))?;
        Ok(SettingsFile { path })
    }

    fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl Drop for SettingsFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The directory a shell is started in. On Windows a canonical path is a
/// verbatim `\\?\C:\...` path, which Git Bash cannot use as a working
/// directory, so a drive path loses the prefix here and only here: the
/// containment checks elsewhere compare canonical paths with canonical
/// paths and keep it.
fn shell_dir(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    if let Some(rest) = path.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        if rest.as_bytes().get(1) == Some(&b':') {
            return PathBuf::from(rest);
        }
    }
    path
}

/// A second handle on an output pipe, polled for hangup while a reader
/// thread owns the first. Windows has no poll on a pipe, so it has nothing
/// to hold and reads the reader's own EOF flag instead.
#[cfg(unix)]
type Probe = OwnedFd;
#[cfg(windows)]
struct Probe;

#[cfg(unix)]
fn probe(stream: &impl AsRawFd) -> Result<Probe, ToolError> {
    duplicate_fd(stream.as_raw_fd())
}

#[cfg(windows)]
fn probe<T>(_stream: &T) -> Result<Probe, ToolError> {
    Ok(Probe)
}

#[cfg(windows)]
fn stream_closed(eof: &AtomicBool, _probe: &Probe) -> Result<bool, ToolError> {
    Ok(eof.load(Ordering::SeqCst))
}

/// Whether the shell has exited. Unix asks without reaping, so the pid
/// cannot be reused while the group is still being killed. A Windows
/// process handle stays valid until it is closed, so `try_wait` is enough.
#[cfg(unix)]
fn child_exited(child: &mut Child) -> Result<bool, ToolError> {
    child_exited_unreaped(child.id() as i32)
}

#[cfg(windows)]
fn child_exited(child: &mut Child) -> Result<bool, ToolError> {
    child
        .try_wait()
        .map(|status| status.is_some())
        .map_err(|e| ToolError::new(format!("observe child: {e}")))
}

#[cfg(unix)]
fn duplicate_fd(fd: i32) -> Result<OwnedFd, ToolError> {
    let duplicated = unsafe { libc::dup(fd) };
    if duplicated == -1 {
        return Err(ToolError::new(format!(
            "duplicate output pipe: {}",
            io::Error::last_os_error()
        )));
    }
    Ok(unsafe { OwnedFd::from_raw_fd(duplicated) })
}

#[cfg(unix)]
fn stream_closed(eof: &AtomicBool, probe: &OwnedFd) -> Result<bool, ToolError> {
    if eof.load(Ordering::SeqCst) {
        return Ok(true);
    }
    let mut descriptor = libc::pollfd {
        fd: probe.as_raw_fd(),
        events: libc::POLLHUP,
        revents: 0,
    };
    let result = unsafe { libc::poll(&mut descriptor, 1, 0) };
    if result == -1 {
        return Err(ToolError::new(format!(
            "poll output pipe: {}",
            io::Error::last_os_error()
        )));
    }
    Ok(descriptor.revents & libc::POLLHUP != 0)
}

#[cfg(unix)]
fn child_exited_unreaped(pid: i32) -> Result<bool, ToolError> {
    let mut info = unsafe { std::mem::zeroed::<libc::siginfo_t>() };
    let result = unsafe {
        libc::waitid(
            libc::P_PID,
            pid as libc::id_t,
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    if result == -1 {
        return Err(ToolError::new(format!(
            "observe child: {}",
            io::Error::last_os_error()
        )));
    }
    Ok(unsafe { info.si_pid() } != 0)
}

/// Whether a failed group kill means the group had nothing left to kill.
///
/// ESRCH is the obvious one: no such process group. EPERM is the same
/// situation wearing a different errno. Every member of this group is a
/// process we spawned, so we are always allowed to signal it while it is
/// alive; the kernel only refuses when there is nothing signalable there.
/// On macOS a group whose last member is an exited-but-unreaped child
/// answers EPERM rather than ESRCH, and both callers below reach this
/// after the child is known to have exited. The third caller,
/// `tools::Context::kill_background_process`, may reach it while the
/// group is still running; there the same reading holds, because that
/// group was also created by us with setpgid.
///
/// Anything else is a real error and still fails the run. Getting this
/// wrong in the forgiving direction would hide a kill that did not happen;
/// getting it wrong in the strict direction is what produced a flaky test
/// suite, because a command that had already succeeded failed while
/// cleaning up something that was no longer there.
#[cfg(unix)]
fn kill_error_is_already_gone(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(libc::ESRCH) | Some(libc::EPERM))
}

#[cfg(unix)]
pub(crate) fn kill_process_group(pgid: i32) -> io::Result<()> {
    if unsafe { libc::kill(-pgid, libc::SIGKILL) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if kill_error_is_already_gone(&error) {
        Ok(())
    } else {
        Err(error)
    }
}

// `vars_os` rather than `vars`: `vars` panics on a name or value that is not
// valid Unicode, and one stray byte in the environment must not take the
// redaction path down. Values stay raw bytes so a non-UTF-8 secret is still
// redacted from the byte stream. The lossy view of the name keeps every ASCII
// byte as it was, so the keyword match is exactly the old byte match.
//
// The name match alone sweeps in flags and limits that are not secrets:
// `..._KEYS_FACT=1`, `TOKENIZERS_PARALLELISM=false`, `MAX_TOKENS=128000`.
// Treating such a value as a secret replaces every `1` or `false` in command
// output, and in the task text and replies `redact_secrets` covers, with the
// marker (#327). So a value under `MIN_SECRET_LEN` bytes is not a secret.
// Eight because it is the shortest length a real credential has in practice:
// it is the usual minimum a password policy accepts, and issued API keys
// and tokens are several times longer, while booleans, flags and counts up
// to seven digits fall under it. A value shorter than that has too little
// entropy for hiding it to protect anything, and redacting it mostly tells
// the reader what it was. The rule is length only, on purpose: any value of
// eight bytes or more under a matching name is redacted exactly as before.
const MIN_SECRET_LEN: usize = 8;

fn secret_values() -> Vec<Vec<u8>> {
    let mut seen = HashSet::new();
    let mut values = Vec::new();
    for (name, value) in std::env::vars_os() {
        let name = name.to_string_lossy().to_ascii_uppercase();
        let value = value.into_encoded_bytes();
        if value.len() >= MIN_SECRET_LEN
            && ["KEY", "TOKEN", "SECRET", "PASSWORD"]
                .iter()
                .any(|pattern| name.contains(pattern))
            && seen.insert(value.clone())
        {
            values.push(value);
        }
    }
    values.sort_by_key(|value| std::cmp::Reverse(value.len()));
    values
}

#[allow(dead_code)]
pub(crate) fn redact_secrets(input: &str) -> String {
    let mut output = input.to_string();
    for secret in secret_values() {
        if let Ok(secret) = std::str::from_utf8(&secret) {
            if !secret.is_empty() {
                output = output.replace(secret, "[REDACTED]");
            }
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    // The three errnos that decide whether a failed group kill is a real
    // failure. ESRCH and EPERM both mean the group had nothing left in it
    // that we could signal, which is the outcome the kill wanted. EINVAL
    // means the call itself was wrong and must still be reported.
    //
    // EPERM is the one that used to be missing, and it was not theoretical:
    // `cargo test -p zorp-agent --lib sandbox::` failed roughly once in
    // twenty-five runs on macOS with "kill process group: Operation not
    // permitted (os error 1)", taking whichever sandbox test happened to
    // lose the race. The child is already confirmed dead by
    // `child_exited_unreaped` before this kill is attempted, so on a group
    // holding only an unreaped zombie macOS answers EPERM where Linux
    // answers ESRCH. Same fact, different errno, and only one of them was
    // being forgiven.
    #[cfg(unix)]
    #[test]
    fn a_group_that_is_already_gone_is_not_a_failed_kill() {
        assert!(kill_error_is_already_gone(&io::Error::from_raw_os_error(
            libc::ESRCH
        )));
        assert!(kill_error_is_already_gone(&io::Error::from_raw_os_error(
            libc::EPERM
        )));
        assert!(!kill_error_is_already_gone(&io::Error::from_raw_os_error(
            libc::EINVAL
        )));
    }
    #[cfg(unix)]
    use std::os::unix::ffi::OsStringExt;
    use std::sync::Mutex;
    use std::thread;

    // Environment mutation is process-global, so every test that changes it
    // holds this lock for the mutation's full lifetime.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[cfg(unix)]
    #[test]
    fn observes_child_exit_without_reaping_it() {
        let mut child = Command::new("/bin/sh")
            .arg("-c")
            .arg("exit 7")
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        while !child_exited_unreaped(child.id() as i32).unwrap() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        }

        assert_eq!(child.wait().unwrap().code(), Some(7));
    }

    struct EnvVarGuard(&'static str, Option<std::ffi::OsString>);

    impl EnvVarGuard {
        fn set(name: &'static str, value: &str) -> Self {
            Self::set_os(name, value)
        }

        fn set_os(name: &'static str, value: impl AsRef<std::ffi::OsStr>) -> Self {
            let previous = std::env::var_os(name);
            std::env::set_var(name, value);
            Self(name, previous)
        }
    }

    #[test]
    fn env_var_with_secret_keyword_is_redacted() {
        let _env_lock = ENV_LOCK.lock().unwrap();
        let _env = EnvVarGuard::set("ZORP_TEST_SECRET", "test-secret-value");
        let dir = tempfile::tempdir().unwrap();
        let out = Sandbox::new(dir.path().to_path_buf(), cancel_token())
            .run("printf '%s' \"$ZORP_TEST_SECRET\"")
            .unwrap();

        assert_eq!(out.stdout, "[REDACTED]");
    }

    #[cfg(unix)]
    #[test]
    fn snapshots_non_unicode_environment_best_effort() {
        let _env_lock = ENV_LOCK.lock().unwrap();
        let invalid = std::ffi::OsString::from_vec(b"non-\xffunicode".to_vec());
        let _env = EnvVarGuard::set_os("ZORP_TEST_SECRET", &invalid);
        let dir = tempfile::tempdir().unwrap();

        let out = Sandbox::new(dir.path().to_path_buf(), cancel_token())
            .run("printf '%s' \"$ZORP_TEST_SECRET\"")
            .unwrap();

        assert_eq!(out.stdout, "[REDACTED]");
        assert!(!out.stdout.contains('\u{FFFD}'));
    }

    // A non-Unicode name must not panic the snapshot, and a lowercase
    // keyword in a name still counts.
    #[cfg(unix)]
    #[test]
    fn non_unicode_name_does_not_panic_and_match_ignores_case() {
        let _env_lock = ENV_LOCK.lock().unwrap();
        let bad_name = std::ffi::OsString::from_vec(vec![b'Z', 0xff, b'_', b'k', b'e', b'y']);
        let previous = std::env::var_os(&bad_name);
        std::env::set_var(&bad_name, "bad-name-value");
        let _lower = EnvVarGuard::set("zorp_test_api_token", "lower-case-value");

        let values = secret_values();

        match previous {
            Some(value) => std::env::set_var(&bad_name, value),
            None => std::env::remove_var(&bad_name),
        }
        assert!(values.contains(&b"bad-name-value".to_vec()));
        assert!(values.contains(&b"lower-case-value".to_vec()));
    }

    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            match self.1.take() {
                Some(value) => std::env::set_var(self.0, value),
                None => std::env::remove_var(self.0),
            }
        }
    }

    // This is about the cap, so it runs with no secrets at all rather than
    // whatever the host's environment happens to hold (#327).
    #[test]
    fn output_below_cap_is_not_dropped_after_head_fills() {
        let dir = tempfile::tempdir().unwrap();
        let sandbox = Sandbox::new(dir.path().to_path_buf(), cancel_token()).with_output_cap(10);
        sandbox.secrets.set(Arc::new(Vec::new())).unwrap();
        let out = sandbox.run("printf 12345678").unwrap();

        assert_eq!(out.stdout, "12345678");
    }

    // #327: a flag under a secret-looking name is not a secret. These are the
    // shapes that were swept in, through the real environment.
    #[test]
    fn short_value_under_a_secret_looking_name_is_not_redacted() {
        let _env_lock = ENV_LOCK.lock().unwrap();
        let _flag = EnvVarGuard::set("ZORP_TEST_ENV_KEYS_FACT", "1");
        let _bool = EnvVarGuard::set("ZORP_TEST_TOKENIZERS_PARALLELISM", "false");
        let _limit = EnvVarGuard::set("ZORP_TEST_MAX_TOKENS", "128000");
        let _seven = EnvVarGuard::set("ZORP_TEST_SECRET", "1234567");

        let values = secret_values();
        assert!(values.iter().all(|value| value.len() >= MIN_SECRET_LEN));

        let dir = tempfile::tempdir().unwrap();
        let out = Sandbox::new(dir.path().to_path_buf(), cancel_token())
            .with_output_cap(10)
            .run("printf 12345678")
            .unwrap();
        assert_eq!(out.stdout, "12345678");
        assert_eq!(
            redact_secrets("1 false 128000 1234567"),
            "1 false 128000 1234567"
        );
    }

    // The other side of the same line: eight bytes is a secret, in command
    // output and in text, and so is a key of ordinary length.
    #[test]
    fn value_at_the_minimum_length_and_an_ordinary_key_are_still_redacted() {
        let _env_lock = ENV_LOCK.lock().unwrap();
        let key = "sk-test-0123456789abcdefghijklmnopqrstuv";
        let _password = EnvVarGuard::set("ZORP_TEST_PASSWORD", "hunter22");
        let _key = EnvVarGuard::set("ZORP_TEST_API_KEY", key);
        let dir = tempfile::tempdir().unwrap();

        let out = Sandbox::new(dir.path().to_path_buf(), cancel_token())
            .run("printf '%s %s' \"$ZORP_TEST_PASSWORD\" \"$ZORP_TEST_API_KEY\"")
            .unwrap();

        assert_eq!(out.stdout, "[REDACTED] [REDACTED]");
        assert_eq!(
            redact_secrets(&format!("a hunter22 b {key} c")),
            "a [REDACTED] b [REDACTED] c"
        );
    }

    // Output that fit the cap as the command wrote it comes back whole even
    // though the marker is longer than the secret it replaces.
    #[test]
    fn redaction_does_not_truncate_output_that_was_under_the_cap() {
        let _env_lock = ENV_LOCK.lock().unwrap();
        let _password = EnvVarGuard::set("ZORP_TEST_PASSWORD", "hunter22");
        let dir = tempfile::tempdir().unwrap();

        let out = Sandbox::new(dir.path().to_path_buf(), cancel_token())
            .with_output_cap(21)
            .run("printf 'a:hunter22 b:hunter22'")
            .unwrap();

        assert_eq!(out.stdout, "a:[REDACTED] b:[REDACTED]");
    }

    #[test]
    fn eof_signal_precedes_delayed_reader_finalization() {
        let dir = tempfile::tempdir().unwrap();
        let out = Sandbox::new(dir.path().to_path_buf(), cancel_token())
            .with_timeout(Duration::from_secs(1))
            .with_reader_finalize_delay(Duration::from_millis(100))
            .run("printf done")
            .unwrap();

        assert_eq!(out.stdout, "done");
        assert!(!out.timed_out);
    }

    #[test]
    fn truncation_preserves_utf8_boundaries_and_uses_one_marker() {
        let dir = tempfile::tempdir().unwrap();
        let out = Sandbox::new(dir.path().to_path_buf(), cancel_token())
            .with_output_cap(40)
            .run("printf 'éééééééééééééééééééééééééééé'")
            .unwrap();

        assert!(!out.stdout.contains('\u{fffd}'));
        assert_eq!(out.stdout.matches("truncated").count(), 1);
        assert!(out.stdout.starts_with("éé"));
        assert!(out.stdout.ends_with("éé"));
        assert!(out.stdout.len() <= 40);
    }

    #[test]
    fn completed_shell_kills_background_descendants_before_joining_readers() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("background-survived");
        let command = format!("(sleep 1; touch '{}') &", marker.display());
        let started = Instant::now();
        let out = Sandbox::new(dir.path().to_path_buf(), cancel_token())
            .with_timeout(Duration::from_millis(150))
            .run(&command)
            .unwrap();

        assert!(!out.timed_out);
        assert!(started.elapsed() < Duration::from_millis(500));
        thread::sleep(Duration::from_millis(1100));
        assert!(!marker.exists());
    }

    #[cfg(unix)]
    #[test]
    fn runs_at_repo_root_and_captures_both_streams() {
        let dir = tempfile::tempdir().unwrap();
        let out = Sandbox::new(dir.path().to_path_buf(), cancel_token())
            .with_timeout(Duration::from_secs(2))
            .run("pwd; printf err >&2; exit 7")
            .unwrap();
        assert_eq!(out.status, Some(7));
        assert_eq!(
            out.stdout.trim(),
            dir.path().canonicalize().unwrap().display().to_string()
        );
        assert_eq!(out.stderr, "err");
    }

    // Git Bash prints `/c/Users/...` for `pwd`; `pwd -W` is the same
    // directory in the form Windows writes it, with forward slashes.
    #[cfg(windows)]
    #[test]
    fn runs_at_repo_root_and_captures_both_streams() {
        let dir = tempfile::tempdir().unwrap();
        let out = Sandbox::new(dir.path().to_path_buf(), cancel_token())
            .with_timeout(Duration::from_secs(5))
            .run("pwd -W; printf err >&2; exit 7")
            .unwrap();
        assert_eq!(out.status, Some(7));
        assert_eq!(
            PathBuf::from(out.stdout.trim().replace('/', "\\")),
            shell_dir(dir.path().canonicalize().unwrap())
        );
        assert_eq!(out.stderr, "err");
    }

    #[test]
    fn caps_and_redacts_output() {
        let _env_lock = ENV_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let _env = EnvVarGuard::set("ZORP_TEST_SECRET_TOKEN", "m4-secret-value");
        let out = Sandbox::new(dir.path().to_path_buf(), cancel_token())
            .with_output_cap(128)
            .run("printf '%s' \"$ZORP_TEST_SECRET_TOKEN\"; yes x | head -c 256")
            .unwrap();
        assert!(!out.stdout.contains("m4-secret-value"));
        assert!(out.stdout.contains("[REDACTED]"));
        assert!(out.stdout.contains("truncated"));
    }

    #[test]
    fn cut_output_names_the_file_holding_all_of_it() {
        let dir = tempfile::tempdir().unwrap();
        let out = Sandbox::new(dir.path().to_path_buf(), cancel_token())
            .with_output_cap(1024)
            .run("seq 1 5000")
            .unwrap();
        let path = out
            .stdout
            .split_whitespace()
            .find(|w| w.contains("zorp-output"))
            .map(|w| w.trim_end_matches(';'))
            .expect("no file named in cut output");
        let whole = std::fs::read_to_string(path).unwrap();
        assert_eq!(whole.lines().count(), 5000);
        assert!(whole.contains("\n2500\n"));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn reuses_the_secret_snapshot_across_runs_on_one_sandbox() {
        let _env_lock = ENV_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let _env = EnvVarGuard::set("ZORP_TEST_SECRET_TOKEN", "reused-secret");
        let sandbox = Sandbox::new(dir.path().to_path_buf(), cancel_token());

        let first = sandbox.run("printf reused-secret").unwrap();
        assert_eq!(first.stdout, "[REDACTED]");

        // The variable is gone from the environment now, but the sandbox
        // keeps its first snapshot and still redacts the value.
        std::env::remove_var("ZORP_TEST_SECRET_TOKEN");
        let second = sandbox.run("printf reused-secret").unwrap();
        assert_eq!(second.stdout, "[REDACTED]");
    }

    #[test]
    fn snapshots_secrets_before_the_child_runs() {
        let _env_lock = ENV_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let _env = EnvVarGuard::set("ZORP_TEST_SECRET_TOKEN", "snapshot-secret");
        let remover = thread::spawn(|| {
            thread::sleep(Duration::from_millis(40));
            std::env::remove_var("ZORP_TEST_SECRET_TOKEN");
        });
        let out = Sandbox::new(dir.path().to_path_buf(), cancel_token())
            .with_timeout(Duration::from_secs(1))
            .run("sleep 0.1; printf snapshot-secret")
            .unwrap();
        remover.join().unwrap();

        assert_eq!(out.stdout, "[REDACTED]");
    }

    #[test]
    fn redacts_longest_overlapping_secret_before_truncation() {
        let _env_lock = ENV_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let _short = EnvVarGuard::set("ZORP_TEST_TOKEN", "abcdefgh");
        let _long = EnvVarGuard::set("ZORP_TEST_SECRET", "abcdefghijklmnop");
        let out = Sandbox::new(dir.path().to_path_buf(), cancel_token())
            .with_output_cap(40)
            .run("printf xxabcdefghijklmnop0123456789")
            .unwrap();

        assert!(!out.stdout.contains("abcdefgh"));
        assert!(!out.stdout.contains("ijklmnop"));
        assert!(out.stdout.contains("[REDACTED]"));
    }

    #[test]
    fn timeout_kills_descendant_process_group() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("late.txt");
        let command = format!("(sleep 1; touch '{}') & wait", marker.display());
        let out = Sandbox::new(dir.path().to_path_buf(), cancel_token())
            .with_timeout(Duration::from_millis(100))
            .run(&command)
            .unwrap();
        assert!(out.timed_out);
        thread::sleep(Duration::from_millis(1200));
        assert!(!marker.exists());
    }

    #[test]
    fn cancellation_kills_running_group() {
        let dir = tempfile::tempdir().unwrap();
        let token = cancel_token();
        let setter = token.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(80));
            setter.store(true, Ordering::SeqCst);
        });
        let out = Sandbox::new(dir.path().to_path_buf(), token)
            .with_timeout(Duration::from_secs(2))
            .run("sleep 10")
            .unwrap();
        assert!(out.cancelled);
    }

    /// Whether a sandboxed command could actually run here. The enforcement
    /// tests below only mean anything when it can, so they skip when it
    /// cannot rather than failing on a machine with no `srt` installed.
    fn srt_usable() -> bool {
        srt::detect().usable()
    }

    /// The one thing a sandbox must never do: silently run a command that
    /// asked for a wall without one. With `srt` missing, a mode is a loud
    /// refusal naming what is missing, and never a fall back to running
    /// unsandboxed. Only asserts when `srt` is actually absent.
    #[cfg(unix)]
    #[test]
    fn a_missing_srt_refuses_rather_than_running_unsandboxed() {
        if srt_usable() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let err = Sandbox::new(dir.path().to_path_buf(), cancel_token())
            .with_mode(SandboxMode::Workspace)
            .run("printf hi")
            .unwrap_err();
        let text = err.message;
        assert!(text.contains("sandbox mode workspace"), "{text}");
        assert!(text.contains("srt"), "{text}");
    }

    /// A sandbox whose probe has already answered, so a test can say what
    /// `srt` looks like without one being installed and without touching
    /// `PATH`, which every other test in the process shares.
    fn sandbox_with_srt(dir: &std::path::Path, mode: SandboxMode, usable: bool) -> Sandbox {
        let sandbox = Sandbox::new(dir.to_path_buf(), cancel_token()).with_mode(mode);
        let status = SrtStatus {
            present: usable,
            version: None,
            missing: if usable {
                Vec::new()
            } else {
                vec!["srt".to_string()]
            },
        };
        sandbox.srt_status.set(status).unwrap();
        sandbox
    }

    /// The command both paths spawn. Under a mode it is `srt` around the
    /// shell, and under `off` it is the shell. The background path is built
    /// from this same function, which is the whole fix: it used to build its
    /// own bare shell and never looked at the mode.
    #[test]
    fn a_mode_wraps_the_shell_command_in_srt_and_off_does_not() {
        let dir = tempfile::tempdir().unwrap();
        for mode in [
            SandboxMode::Workspace,
            SandboxMode::Build,
            SandboxMode::ReadOnly,
        ] {
            let sandbox = sandbox_with_srt(dir.path(), mode, true);
            let (cmd, settings) = sandbox.shell_command("sleep 30").unwrap();
            let settings = settings.expect("a mode writes a settings file");
            assert_eq!(cmd.get_program(), srt::SRT_BIN, "{mode}");
            let args: Vec<_> = cmd.get_args().map(|a| a.to_os_string()).collect();
            assert_eq!(
                args,
                srt::wrap(settings.path(), &shell().unwrap(), "sleep 30"),
                "{mode}"
            );
        }
        let sandbox = sandbox_with_srt(dir.path(), SandboxMode::Off, false);
        let (cmd, settings) = sandbox.shell_command("sleep 30").unwrap();
        assert!(settings.is_none());
        assert_eq!(cmd.get_program(), shell().unwrap().as_os_str());
    }

    /// A background process under a mode that cannot run is refused with the
    /// same words as a waited-for command, and nothing is started. Before
    /// this it ran as a bare shell with no wall at all.
    #[test]
    fn a_background_process_is_refused_when_the_mode_cannot_run() {
        let dir = tempfile::tempdir().unwrap();
        for mode in [
            SandboxMode::Workspace,
            SandboxMode::Build,
            SandboxMode::ReadOnly,
        ] {
            let sandbox = sandbox_with_srt(dir.path(), mode, false);
            let foreground = sandbox.run("printf hi").unwrap_err().message;
            let background = match sandbox.spawn_background("touch started") {
                Err(e) => e.message,
                Ok((mut child, group)) => {
                    let _ = group.kill();
                    let _ = child.wait();
                    panic!("a background process started under {mode} with no srt");
                }
            };
            assert_eq!(background, foreground);
            assert!(
                background.contains(&format!("sandbox mode {mode} was requested but cannot run")),
                "{background}"
            );
        }
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !dir.path().join("started").exists(),
            "the refused command ran anyway"
        );
    }

    /// A background process under `workspace` is behind the same wall as a
    /// waited-for command: it can write inside the workspace and cannot
    /// write outside it. Skipped when `srt` is not installed.
    #[cfg(unix)]
    #[test]
    fn workspace_mode_confines_a_background_process() {
        if !srt_usable() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir_in(std::env::var("HOME").unwrap()).unwrap();
        let escaped = outside.path().join("escaped");
        let sandbox = Sandbox::new(dir.path().to_path_buf(), cancel_token())
            .with_mode(SandboxMode::Workspace);
        let (mut child, group) = sandbox
            .spawn_background(&format!(
                "touch '{}'; touch inside; sleep 30",
                escaped.display()
            ))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !dir.path().join("inside").exists() {
            assert!(
                Instant::now() < deadline,
                "the background process never ran"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let wrote_outside = escaped.exists();
        group.kill().unwrap();
        let _ = child.wait();
        assert!(
            !wrote_outside,
            "a background process wrote outside the workspace"
        );
    }

    /// `off` is unchanged: no `srt`, no refusal, the shell runs directly.
    #[cfg(unix)]
    #[test]
    fn off_mode_runs_the_shell_directly_even_without_srt() {
        let dir = tempfile::tempdir().unwrap();
        let out = Sandbox::new(dir.path().to_path_buf(), cancel_token())
            .with_mode(SandboxMode::Off)
            .run("printf ok")
            .unwrap();
        assert_eq!(out.stdout, "ok");
    }

    /// A write inside the workspace succeeds under `workspace`. Skipped when
    /// `srt` is not installed.
    #[cfg(unix)]
    #[test]
    fn workspace_mode_allows_a_write_inside_the_workspace() {
        if !srt_usable() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let out = Sandbox::new(dir.path().to_path_buf(), cancel_token())
            .with_timeout(Duration::from_secs(10))
            .with_mode(SandboxMode::Workspace)
            .run("printf data > inside.txt && cat inside.txt")
            .unwrap();
        assert_eq!(out.status, Some(0), "stderr: {}", out.stderr);
        assert_eq!(out.stdout.trim(), "data");
    }

    /// Reading a credential store is refused under `workspace`, and the
    /// refusal names the rule. Skipped when `srt` is not installed.
    #[cfg(unix)]
    #[test]
    fn workspace_mode_refuses_reading_a_credential_store() {
        if !srt_usable() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let home = std::env::var("HOME").unwrap_or_default();
        let out = Sandbox::new(dir.path().to_path_buf(), cancel_token())
            .with_timeout(Duration::from_secs(10))
            .with_mode(SandboxMode::Workspace)
            .run(&format!("cat '{home}/.ssh/id_rsa'"))
            .unwrap();
        assert_ne!(out.status, Some(0), "reading ~/.ssh should fail");
    }

    /// The network is denied under `workspace`, so a curl to any host fails.
    /// Skipped when `srt` is not installed.
    #[cfg(unix)]
    #[test]
    fn workspace_mode_refuses_the_network() {
        if !srt_usable() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let out = Sandbox::new(dir.path().to_path_buf(), cancel_token())
            .with_timeout(Duration::from_secs(10))
            .with_mode(SandboxMode::Workspace)
            .run("curl -sS --max-time 5 https://example.com")
            .unwrap();
        assert_ne!(out.status, Some(0), "the network should be denied");
    }
}

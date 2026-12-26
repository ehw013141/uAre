use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

pub const DEFAULT_TIMEOUT_SECS: u64 = 30;
pub const MAX_TIMEOUT_SECS: u64 = 120;
pub const MAX_OUTPUT_CHARS: usize = 12_000;
const MAX_CAPTURE_BYTES: usize = 512 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(30);

#[derive(Debug, Clone)]
pub struct ShellOutcome {
    pub exit_code: i32,
    pub output: String,
    pub timed_out: bool,
    pub cancelled: bool,
    pub truncated: bool,
}

pub fn truncate_chars(text: &str, max: usize) -> (String, bool) {
    if text.chars().count() <= max {
        return (text.to_string(), false);
    }
    let cut: String = text.chars().take(max).collect();
    (cut, true)
}

fn build_command(command: &str) -> Command {
    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        use std::os::windows::process::CommandExt;
        let script = format!(
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; $OutputEncoding = [System.Text.Encoding]::UTF8; {command}"
        );
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd
    }
    #[cfg(not(target_os = "windows"))]
    {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", command]);
        cmd
    }
}

fn kill_tree(child: &mut Child) {
    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        use std::os::windows::process::CommandExt;
        let pid = child.id().to_string();
        let mut killer = Command::new("taskkill");
        killer.args(["/F", "/T", "/PID", &pid]);
        killer.creation_flags(CREATE_NO_WINDOW);
        killer.stdout(Stdio::null()).stderr(Stdio::null());
        let _ = killer.status();
    }
    let _ = child.kill();
}

fn spawn_reader<R: Read + Send + 'static>(
    mut reader: R,
) -> std::thread::JoinHandle<(Vec<u8>, bool)> {
    std::thread::spawn(move || {
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 8192];
        let mut truncated = false;
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if buf.len() < MAX_CAPTURE_BYTES {
                        let take = (MAX_CAPTURE_BYTES - buf.len()).min(n);
                        buf.extend_from_slice(&chunk[..take]);
                        if take < n {
                            truncated = true;
                        }
                    } else {
                        truncated = true;
                    }
                }
                Err(_) => break,
            }
        }
        (buf, truncated)
    })
}

pub fn run_shell_command(
    command: &str,
    cwd: &Path,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<ShellOutcome, String> {
    if !cwd.is_dir() {
        return Err("执行目录不存在，请检查后重试。".to_string());
    }
    let mut child = build_command(command)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "启动命令失败，请稍后再试。".to_string())?;
    let out_handle = child
        .stdout
        .take()
        .map(spawn_reader)
        .ok_or_else(|| "命令输出通道没有打开。".to_string())?;
    let err_handle = child
        .stderr
        .take()
        .map(spawn_reader)
        .ok_or_else(|| "命令输出通道没有打开。".to_string())?;

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let mut cancelled = false;
    let mut exit_code: i32 = -1;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                exit_code = status.code().unwrap_or(-1);
                break;
            }
            Ok(None) => {
                if cancel.is_cancelled() {
                    cancelled = true;
                    kill_tree(&mut child);
                    let _ = child.wait();
                    break;
                }
                if Instant::now() >= deadline {
                    timed_out = true;
                    kill_tree(&mut child);
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(POLL_INTERVAL);
            }
            Err(_) => {
                kill_tree(&mut child);
                let _ = child.wait();
                break;
            }
        }
    }

    let (out_bytes, out_truncated) = out_handle.join().unwrap_or_else(|_| (Vec::new(), false));
    let (err_bytes, err_truncated) = err_handle.join().unwrap_or_else(|_| (Vec::new(), false));
    let mut combined = String::from_utf8_lossy(&out_bytes).to_string();
    let err_text = String::from_utf8_lossy(&err_bytes).to_string();
    if !err_text.is_empty() {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&err_text);
    }
    Ok(ShellOutcome {
        exit_code,
        output: combined.trim_end().to_string(),
        timed_out,
        cancelled,
        truncated: out_truncated || err_truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static SEQ: AtomicU32 = AtomicU32::new(0);

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "uare-shell-{}-{}-{}",
            name,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn runs_command_and_decodes_utf8_chinese_output() {
        let dir = temp_dir("utf8");
        let outcome = run_shell_command(
            "Write-Output '你好，世界'",
            &dir,
            Duration::from_secs(30),
            &CancellationToken::new(),
        )
        .unwrap();
        assert!(!outcome.timed_out);
        assert!(!outcome.cancelled);
        assert_eq!(outcome.exit_code, 0);
        assert!(
            outcome.output.contains("你好，世界"),
            "unexpected output: {}",
            outcome.output
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn timeout_kills_process_tree_promptly() {
        let dir = temp_dir("timeout");
        let started = Instant::now();
        let outcome = run_shell_command(
            "Start-Sleep -Seconds 20",
            &dir,
            Duration::from_secs(1),
            &CancellationToken::new(),
        )
        .unwrap();
        assert!(outcome.timed_out);
        assert!(!outcome.cancelled);
        assert!(started.elapsed() < Duration::from_secs(8));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_token_stops_running_command() {
        let dir = temp_dir("cancel");
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            token.cancel();
        });
        let started = Instant::now();
        let outcome = run_shell_command(
            "Start-Sleep -Seconds 20",
            &dir,
            Duration::from_secs(30),
            &cancel,
        )
        .unwrap();
        handle.join().unwrap();
        assert!(outcome.cancelled);
        assert!(!outcome.timed_out);
        assert!(started.elapsed() < Duration::from_secs(8));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn truncate_chars_marks_overflow() {
        let (cut, truncated) = truncate_chars("一二三四五", 3);
        assert!(truncated);
        assert_eq!(cut, "一二三");
        let (full, truncated) = truncate_chars("abc", 3);
        assert!(!truncated);
        assert_eq!(full, "abc");
    }
}

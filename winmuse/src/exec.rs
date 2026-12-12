//! Command execution (fork spec section 4): one-shot `exec` plus
//! persistent named shell sessions, all in the interactive session
//! (the resident process already runs there). Children get
//! CREATE_NO_WINDOW so nothing flashes on the desktop.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Safety bound for captured command output (section 4.4):
/// normal oversized output flows through the standard marked
/// result trimming with the raw text retrievable; this cap
/// only bounds memory for pathological output (tail kept,
/// marked by truncate()).
const MAX_CAPTURE: usize = 8 * 1024 * 1024;

fn spawn_reader<R: Read + Send + 'static>(mut src: R, buf: Arc<Mutex<ShellBuffer>>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        loop {
            match src.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let text = String::from_utf8_lossy(&chunk[..n]).into_owned();
                    let mut b = buf.lock().unwrap();
                    b.data.push_str(&text);
                    if b.data.len() > MAX_CAPTURE * 2 {
                        let cut = b.data.len() - MAX_CAPTURE;
                        b.data.drain(..cut);
                    }
                    b.last_write = Instant::now();
                }
            }
        }
    })
}

pub struct ShellBuffer {
    pub data: String,
    pub last_write: Instant,
}

pub struct ShellSession {
    pub child: Child,
    pub stdin: Option<ChildStdin>,
    pub buffer: Arc<Mutex<ShellBuffer>>,
    pub shell_kind: String,
    pub started: Instant,
}

impl ShellSession {
    fn drain(&self) -> String {
        let mut b = self.buffer.lock().unwrap();
        std::mem::take(&mut b.data)
    }
}

pub type ShellMap = Arc<Mutex<HashMap<String, ShellSession>>>;

fn base_command(shell: &str) -> Result<Command, String> {
    let mut cmd = match shell {
        "cmd" => {
            let mut c = Command::new("cmd.exe");
            c.args(["/d", "/q"]);
            c
        }
        "powershell" | "pwsh" => {
            let mut c = Command::new(if shell == "pwsh" { "pwsh.exe" } else { "powershell.exe" });
            c.args(["-NoProfile", "-NoLogo", "-NonInteractive"]);
            c
        }
        other => return Err(format!("unknown shell '{other}' (expected cmd or powershell)")),
    };
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    Ok(cmd)
}

pub fn normalize_shell(s: &str) -> Result<String, String> {
    match s.to_lowercase().as_str() {
        "" | "cmd" => Ok("cmd".to_string()),
        "powershell" | "pwsh" => Ok("powershell".to_string()),
        other => Err(format!("unknown shell '{other}' (expected cmd or powershell)")),
    }
}

fn truncate(s: String) -> (String, bool) {
    if s.len() > MAX_CAPTURE {
        let tail_start = s.len() - MAX_CAPTURE;
        let mut cut = tail_start;
        while cut < s.len() && !s.is_char_boundary(cut) {
            cut += 1;
        }
        (format!("...[truncated {} bytes]...\n{}", tail_start, &s[cut..]), true)
    } else {
        (s, false)
    }
}

/// One-shot command. Returns (exit_code, stdout, stderr, timed_out).
pub fn exec_oneshot(command: &str, shell: &str, timeout_s: f64) -> Result<(Option<i32>, String, String, bool), String> {
    if command.trim().is_empty() {
        return Err("empty command".to_string());
    }
    let kind = normalize_shell(shell)?;
    let mut cmd = base_command(&kind)?;
    match kind.as_str() {
        "cmd" => {
            cmd.arg("/c").arg(command);
        }
        _ => {
            cmd.arg("-Command").arg(command);
        }
    }
    let mut child = cmd.spawn().map_err(|e| format!("spawn {kind}: {e}"))?;
    let out_pipe = child.stdout.take().expect("stdout piped");
    let err_pipe = child.stderr.take().expect("stderr piped");
    let out_buf = Arc::new(Mutex::new(ShellBuffer { data: String::new(), last_write: Instant::now() }));
    let err_buf = Arc::new(Mutex::new(ShellBuffer { data: String::new(), last_write: Instant::now() }));
    let t1 = spawn_reader(out_pipe, out_buf.clone());
    let t2 = spawn_reader(err_pipe, err_buf.clone());
    let timeout = Duration::from_secs_f64(timeout_s.clamp(0.1, 3600.0));
    let start = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) => {
                if start.elapsed() >= timeout {
                    timed_out = true;
                    let _ = child.kill();
                    break child.wait().ok();
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => return Err(format!("wait: {e}")),
        }
    };
    // Reader threads end at pipe EOF. A detached grandchild
    // (`start notepad.exe`) inherits the pipes and would block
    // the joins forever, so wait only briefly for them to drain
    // (the direct child's output is already flushed by exit).
    let deadline = Instant::now() + Duration::from_millis(600);
    while Instant::now() < deadline && !(t1.is_finished() && t2.is_finished()) {
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(t1);
    drop(t2);
    let stdout = truncate(std::mem::take(&mut out_buf.lock().unwrap().data)).0;
    let stderr = truncate(std::mem::take(&mut err_buf.lock().unwrap().data)).0;
    Ok((status.and_then(|s| s.code()), stdout, stderr, timed_out))
}

pub fn shell_open(map: &ShellMap, name: &str, shell: &str) -> Result<String, String> {
    if name.trim().is_empty() {
        return Err("empty session name".to_string());
    }
    let kind = normalize_shell(shell)?;
    {
        let guard = map.lock().unwrap();
        if guard.contains_key(name) {
            return Err(format!("shell session '{name}' already exists"));
        }
    }
    let mut cmd = base_command(&kind)?;
    if kind == "powershell" {
        // Keep the persistent session in UTF-8 where possible.
        cmd.arg("-Command").arg("$OutputEncoding=[Console]::OutputEncoding=[Text.Encoding]::UTF8; while($true){$line=[Console]::In.ReadLine(); if($null -eq $line){break}; try{Invoke-Expression $line}catch{Write-Output $_} };");
    }
    let mut child = cmd.spawn().map_err(|e| format!("spawn {kind}: {e}"))?;
    let stdin = child.stdin.take();
    let out_pipe = child.stdout.take().expect("stdout piped");
    let err_pipe = child.stderr.take().expect("stderr piped");
    let buffer = Arc::new(Mutex::new(ShellBuffer { data: String::new(), last_write: Instant::now() }));
    let _ = spawn_reader(out_pipe, buffer.clone());
    let _ = spawn_reader(err_pipe, buffer.clone());
    let pid = child.id();
    map.lock().unwrap().insert(
        name.to_string(),
        ShellSession {
            child,
            stdin,
            buffer,
            shell_kind: kind.clone(),
            started: Instant::now(),
        },
    );
    Ok(format!("opened shell '{name}' ({kind}, pid {pid})"))
}

/// Send one line (input may contain newlines: sent verbatim plus a
/// trailing newline), then collect output until it has been quiet
/// for `quiet_ms` or `timeout_s` elapses.
pub fn shell_send(
    map: &ShellMap,
    name: &str,
    input: &str,
    timeout_s: f64,
    quiet_ms: u64,
) -> Result<String, String> {
    let (buffer_arc, mut exited) = {
        let mut guard = map.lock().unwrap();
        let sess = guard.get_mut(name).ok_or_else(|| format!("no shell session '{name}'"))?;
        match sess.child.try_wait() {
            Ok(Some(_)) => (sess.buffer.clone(), true),
            Ok(None) => (sess.buffer.clone(), false),
            Err(_) => (sess.buffer.clone(), false),
        }
    };
    if exited {
        return Err(format!("shell session '{name}' has exited; shell_close it and shell_open a new one"));
    }
    {
        let mut guard = map.lock().unwrap();
        let sess = guard.get_mut(name).ok_or_else(|| format!("no shell session '{name}'"))?;
        let stdin = sess.stdin.as_mut().ok_or_else(|| "shell stdin closed".to_string())?;
        writeln!(stdin, "{input}").map_err(|e| format!("write to shell: {e}"))?;
        let _ = stdin.flush();
    }
    let deadline = Instant::now() + Duration::from_secs_f64(timeout_s.clamp(0.2, 300.0));
    loop {
        std::thread::sleep(Duration::from_millis(40));
        let quiet = {
            let b = buffer_arc.lock().unwrap();
            b.last_write.elapsed() >= Duration::from_millis(quiet_ms.max(50))
        };
        if quiet || Instant::now() >= deadline {
            break;
        }
        // If the child died, stop waiting once output settles.
        let dead = {
            let mut guard = map.lock().unwrap();
            match guard.get_mut(name) {
                Some(s) => matches!(s.child.try_wait(), Ok(Some(_))),
                None => true,
            }
        };
        if dead && quiet {
            break;
        }
        if dead {
            std::thread::sleep(Duration::from_millis(quiet_ms.max(50)));
            break;
        }
    }
    let out = {
        let mut b = buffer_arc.lock().unwrap();
        std::mem::take(&mut b.data)
    };
    let (out, truncated) = truncate(out);
    let _ = &mut exited;
    Ok(if truncated { out } else { out })
}

pub fn shell_list(map: &ShellMap) -> Vec<(String, String, u32, f64, bool)> {
    let mut guard = map.lock().unwrap();
    let mut out: Vec<(String, String, u32, f64, bool)> = Vec::new();
    for (name, sess) in guard.iter_mut() {
        let alive = matches!(sess.child.try_wait(), Ok(None));
        out.push((
            name.clone(),
            sess.shell_kind.clone(),
            sess.child.id(),
            sess.started.elapsed().as_secs_f64(),
            alive,
        ));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

pub fn shell_close(map: &ShellMap, name: &str) -> Result<String, String> {
    let mut sess = map
        .lock()
        .unwrap()
        .remove(name)
        .ok_or_else(|| format!("no shell session '{name}'"))?;
    drop(sess.stdin.take());
    let _ = sess.child.kill();
    let _ = sess.child.wait();
    Ok(format!("closed shell '{name}'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oneshot_echo_succeeds() {
        let (code, stdout, _stderr, timed_out) =
            exec_oneshot("echo w8exec", "cmd", 10.0).expect("exec echo");
        assert_eq!(code, Some(0));
        assert!(stdout.contains("w8exec"), "stdout: {stdout}");
        assert!(!timed_out);
    }

    #[test]
    fn oneshot_timeout_keeps_partial_output() {
        let (_code, stdout, _stderr, timed_out) =
            exec_oneshot("echo w8early & ping -n 31 127.0.0.1 > nul", "cmd", 1.5)
                .expect("exec sleepy");
        assert!(timed_out);
        assert!(stdout.contains("w8early"), "partial stdout: {stdout}");
    }
}

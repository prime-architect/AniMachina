//! Background jobs (Prompt 5): long-running shell commands the
//! agent starts, polls, tails, and kills without blocking a
//! tool call on them. Output is retained in memory (bounded
//! tail per stream; absolute offsets stay meaningful), and
//! finished jobs are retained for one hour up to a count cap.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime};

/// Per-stream retained output bound (spec: at least 4 MiB).
pub const MAX_STREAM_BYTES: usize = 4 * 1024 * 1024;

/// A Command with CREATE_NO_WINDOW so spawned shells never
/// flash a console on the operator's desktop.
fn hidden_command(program: &str) -> Command {
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}
const MAX_RUNNING: usize = 8;
const MAX_FINISHED_RETAINED: usize = 64;
const FINISHED_TTL: Duration = Duration::from_secs(3600);

#[derive(Clone, Debug)]
pub struct JobInfo {
    pub job_id: String,
    pub label: String,
    pub command_line: String,
    pub pid: u32,
    pub status: String,
    pub exit_code: Option<i32>,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub stdout_bytes: u64,
    pub stderr_bytes: u64,
}

impl JobInfo {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "job_id": self.job_id,
            "label": self.label,
            "command_line": self.command_line,
            "pid": self.pid,
            "status": self.status,
            "exit_code": self.exit_code,
            "started_at": self.started_at,
            "ended_at": self.ended_at,
            "stdout_bytes": self.stdout_bytes,
            "stderr_bytes": self.stderr_bytes,
        })
    }
}

pub struct JobOutput {
    pub data: Vec<u8>,
    pub next_offset: u64,
    pub eof: bool,
    pub truncated_from: Option<u64>,
    pub status: String,
    pub total_bytes: u64,
}

#[derive(Default)]
struct StreamBuf {
    data: Vec<u8>,
    /// Absolute offset of data[0] (bytes discarded from the front).
    base: u64,
}

impl StreamBuf {
    fn append(&mut self, chunk: &[u8]) {
        self.data.extend_from_slice(chunk);
        let total = self.base + self.data.len() as u64;
        if total > MAX_STREAM_BYTES as u64 {
            let drop = (total - MAX_STREAM_BYTES as u64) as usize;
            self.data.drain(..drop);
            self.base += drop as u64;
        }
    }
    fn total(&self) -> u64 {
        self.base + self.data.len() as u64
    }
}

struct JobState {
    label: String,
    command_line: String,
    pid: u32,
    status: String,
    exit_code: Option<i32>,
    started_at: String,
    started: SystemTime,
    ended_at: Option<String>,
    ended: Option<SystemTime>,
    stdout: StreamBuf,
    stderr: StreamBuf,
    kill_requested: bool,
}

pub struct Job {
    state: Mutex<JobState>,
}

impl Job {
    pub fn info(&self, job_id: &str) -> JobInfo {
        let st = self.state.lock().unwrap();
        JobInfo {
            job_id: job_id.to_string(),
            label: st.label.clone(),
            command_line: st.command_line.clone(),
            pid: st.pid,
            status: st.status.clone(),
            exit_code: st.exit_code,
            started_at: st.started_at.clone(),
            ended_at: st.ended_at.clone(),
            stdout_bytes: st.stdout.total(),
            stderr_bytes: st.stderr.total(),
        }
    }

    fn output(&self, stream: &str, offset: u64, max_bytes: usize) -> JobOutput {
        let st = self.state.lock().unwrap();
        let buf = if stream == "stderr" { &st.stderr } else { &st.stdout };
        let total = buf.total();
        let start = offset.max(buf.base);
        let end = total.min(start + max_bytes as u64);
        let data = if end > start {
            buf.data[(start - buf.base) as usize..(end - buf.base) as usize].to_vec()
        } else {
            Vec::new()
        };
        JobOutput {
            data,
            next_offset: end,
            eof: end >= total && st.ended.is_some(),
            truncated_from: if offset < buf.base { Some(buf.base) } else { None },
            status: st.status.clone(),
            total_bytes: total,
        }
    }

    fn kill(&self) {
        let pid = {
            let mut st = self.state.lock().unwrap();
            st.kill_requested = true;
            st.pid
        };
        // Tree kill of the shell and everything it spawned.
        let mut cmd = hidden_command("taskkill");
        cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Ok(mut child) = cmd.spawn() {
            let _ = child.wait();
        }
    }
}

pub struct Jobs {
    map: Mutex<HashMap<String, Arc<Job>>>,
    seq: AtomicU64,
}

impl Default for Jobs {
    fn default() -> Self {
        Self::new()
    }
}

impl Jobs {
    pub fn new() -> Self {
        Jobs { map: Mutex::new(HashMap::new()), seq: AtomicU64::new(0) }
    }

    pub fn start(
        &self,
        label: &str,
        command_line: &str,
        shell: &str,
        cwd: &Path,
    ) -> Result<JobInfo, String> {
        self.prune();
        {
            let map = self.map.lock().unwrap();
            let running = map
                .values()
                .filter(|j| j.state.lock().unwrap().ended.is_none())
                .count();
            if running >= MAX_RUNNING {
                return Err(format!(
                    "job_limit: {MAX_RUNNING} jobs already running; poll or kill one first"
                ));
            }
        }
        let mut cmd = match shell {
            "cmd" => {
                let mut c = hidden_command("cmd");
                c.args(["/S", "/C", command_line]);
                c
            }
            _ => {
                let mut c = hidden_command("powershell");
                c.args(["-NoProfile", "-NonInteractive", "-Command", command_line]);
                c
            }
        };
        cmd.current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child: Child = cmd
            .spawn()
            .map_err(|e| format!("could not start job process: {e}"))?;
        let pid = child.id();
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let job_id = format!("job-{seq}");
        let now = SystemTime::now();
        let job = Arc::new(Job {
            state: Mutex::new(JobState {
                label: label.to_string(),
                command_line: command_line.to_string(),
                pid,
                status: "running".to_string(),
                exit_code: None,
                started_at: crate::state::iso8601_time(now),
                started: now,
                ended_at: None,
                ended: None,
                stdout: StreamBuf::default(),
                stderr: StreamBuf::default(),
                kill_requested: false,
            }),
        });
        if let Some(mut pipe) = child.stdout.take() {
            let j = job.clone();
            thread::spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    match pipe.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            j.state.lock().unwrap().stdout.append(&buf[..n]);
                        }
                    }
                }
            });
        }
        if let Some(mut pipe) = child.stderr.take() {
            let j = job.clone();
            thread::spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    match pipe.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            j.state.lock().unwrap().stderr.append(&buf[..n]);
                        }
                    }
                }
            });
        }
        self.map.lock().unwrap().insert(job_id.clone(), job.clone());
        let j = job.clone();
        thread::spawn(move || {
            let status = child.wait();
            let mut st = j.state.lock().unwrap();
            let now = SystemTime::now();
            st.ended = Some(now);
            st.ended_at = Some(crate::state::iso8601_time(now));
            match status {
                Ok(exit) => {
                    st.exit_code = exit.code();
                    st.status = if st.kill_requested {
                        "killed".to_string()
                    } else {
                        "exited".to_string()
                    };
                }
                Err(_) => {
                    st.status = "exited".to_string();
                }
            }
        });
        Ok(job.info(&job_id))
    }

    pub fn get(&self, job_id: &str) -> Option<Arc<Job>> {
        self.map.lock().unwrap().get(job_id).cloned()
    }

    pub fn info(&self, job_id: &str) -> Option<JobInfo> {
        self.get(job_id).map(|j| j.info(job_id))
    }

    pub fn output(
        &self,
        job_id: &str,
        stream: &str,
        offset: u64,
        max_bytes: usize,
    ) -> Option<JobOutput> {
        self.get(job_id).map(|j| j.output(stream, offset, max_bytes))
    }

    pub fn kill(&self, job_id: &str) -> Option<JobInfo> {
        let job = self.get(job_id)?;
        job.kill();
        Some(job.info(job_id))
    }

    pub fn list(&self, status: Option<&str>, limit: usize) -> Vec<JobInfo> {
        self.prune();
        let map = self.map.lock().unwrap();
        let mut rows: Vec<(SystemTime, JobInfo)> = map
            .iter()
            .map(|(id, j)| {
                let info = j.info(id);
                let started = j.state.lock().unwrap().started;
                (started, info)
            })
            .filter(|(_, info)| {
                status.map(|s| info.status == s).unwrap_or(true)
            })
            .collect();
        rows.sort_by(|a, b| b.0.cmp(&a.0));
        rows.truncate(limit.max(1));
        rows.into_iter().map(|(_, info)| info).collect()
    }

    /// Drop finished jobs past the retention TTL, then the
    /// oldest finished jobs beyond the count cap.
    pub fn prune(&self) {
        let mut map = self.map.lock().unwrap();
        let now = SystemTime::now();
        map.retain(|_, j| {
            let st = j.state.lock().unwrap();
            match st.ended {
                None => true,
                Some(ended) => now.duration_since(ended).unwrap_or_default() < FINISHED_TTL,
            }
        });
        let mut finished: Vec<(SystemTime, String)> = map
            .iter()
            .filter_map(|(id, j)| {
                let st = j.state.lock().unwrap();
                st.ended.map(|ended| (ended, id.clone()))
            })
            .collect();
        finished.sort_by_key(|(ended, _)| *ended);
        while finished.len() > MAX_FINISHED_RETAINED {
            let (_, id) = finished.remove(0);
            map.remove(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_finished(jobs: &Jobs, id: &str) -> JobInfo {
        for _ in 0..500 {
            if let Some(info) = jobs.info(id) {
                if info.status != "running" {
                    return info;
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        jobs.info(id).expect("job exists")
    }

    #[test]
    fn echo_job_runs_and_pages_output() {
        let jobs = Jobs::new();
        let dir = std::env::temp_dir();
        let info = jobs
            .start("echo-test", "echo hello", "cmd", &dir)
            .expect("start");
        assert_eq!(info.status, "running");
        let done = wait_finished(&jobs, &info.job_id);
        assert_eq!(done.status, "exited");
        assert_eq!(done.exit_code, Some(0));
        assert!(done.stdout_bytes > 0);
        // Page 3 bytes at a time and reassemble.
        let mut got: Vec<u8> = Vec::new();
        let mut offset = 0u64;
        loop {
            let out = jobs.output(&info.job_id, "stdout", offset, 3).expect("output");
            offset = out.next_offset;
            got.extend_from_slice(&out.data);
            if out.eof {
                break;
            }
            assert!(offset < 10_000, "paging must terminate");
        }
        let text = String::from_utf8_lossy(&got);
        assert!(text.contains("hello"), "output was: {text}");
        // EOF at end now reports eof with no data.
        let tail = jobs.output(&info.job_id, "stdout", offset, 16).expect("output");
        assert!(tail.eof);
        assert!(tail.data.is_empty());
    }

    #[test]
    fn unknown_job_is_none() {
        let jobs = Jobs::new();
        assert!(jobs.info("job-999").is_none());
        assert!(jobs.output("job-999", "stdout", 0, 8).is_none());
        assert!(jobs.kill("job-999").is_none());
    }

    #[test]
    fn kill_stops_a_sleeping_job() {
        let jobs = Jobs::new();
        let dir = std::env::temp_dir();
        let info = jobs
            .start("sleep-test", "Start-Sleep -Seconds 60", "powershell", &dir)
            .expect("start");
        let killed = jobs.kill(&info.job_id).expect("kill");
        let _ = killed;
        let done = wait_finished(&jobs, &info.job_id);
        assert_eq!(done.status, "killed");
        assert!(done.ended_at.is_some());
    }
}

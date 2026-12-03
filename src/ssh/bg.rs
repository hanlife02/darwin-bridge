use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::error::{BridgeError, Result};
use crate::ssh::host::{build_remote_script, posix_shell_quote, HostAlias, JobId};
use crate::ssh::transport::{ExecOptions, SshTransport};

/// Status snapshot of a remote background job stored under `$HOME/.cache/darwin-bridge/jobs/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BgJobStatus {
    pub job_id: String,
    pub state: String,
    pub pid: Option<u32>,
    pub exit_code: Option<i32>,
    pub log_path: String,
}

/// Manages detached background commands on remote macOS hosts.
#[derive(Debug, Clone)]
pub struct BgJobManager<'a> {
    transport: &'a SshTransport,
}

impl<'a> BgJobManager<'a> {
    pub fn new(transport: &'a SshTransport) -> Self {
        Self { transport }
    }

    pub fn start(
        &self,
        host: &HostAlias,
        command: &str,
        cwd: Option<&str>,
        job_id_opt: Option<&str>,
        login_shell: bool,
    ) -> Result<BgJobStatus> {
        let job_id = match job_id_opt {
            Some(raw) => JobId::parse(raw)?,
            None => {
                let ts = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis();
                JobId::parse(&format!("job-{ts}"))?
            }
        };

        let inner_cmd = build_remote_script(command, cwd, &BTreeMap::new(), login_shell)?;
        let job_dir_rel = format!(".cache/darwin-bridge/jobs/{}", job_id.as_str());
        let job_dir_expr = format!("\"$HOME/{job_dir_rel}\"");

        // Pass the inner script over stdin so arbitrary commands never suffer multi-level quoting bugs.
        let launch_script = format!(
            "dir={job_dir_expr}; \
             mkdir -p -- \"$dir\" || exit 1; \
             cat > \"$dir/cmd.sh\"; \
             chmod +x \"$dir/cmd.sh\"; \
             cat > \"$dir/run.sh\" <<'__DB_WRAPPER__'\n\
#!/bin/sh\n\
dir=\"$(CDPATH= cd -- \"$(dirname -- \"$0\")\" && pwd)\"\n\
/bin/sh \"$dir/cmd.sh\"\n\
rc=$?\n\
printf '%s\\n' \"$rc\" > \"$dir/exit_code\"\n\
exit \"$rc\"\n\
__DB_WRAPPER__\n\
             chmod +x \"$dir/run.sh\"; \
             rm -f -- \"$dir/exit_code\"; \
             nohup /bin/sh \"$dir/run.sh\" </dev/null >\"$dir/output.log\" 2>&1 & \
             pid=$!; \
             printf '%s\\n' \"$pid\" > \"$dir/pid\"; \
             printf '%s\\t%s/output.log\\n' \"$pid\" \"$dir\""
        );

        let out = self.transport.run_remote(
            host,
            &launch_script,
            ExecOptions {
                stdin_bytes: Some(inner_cmd.into_bytes()),
                timeout_secs: 30,
                ..ExecOptions::default()
            },
        )?;
        if out.exit_code != 0 {
            return Err(BridgeError::SshExecution {
                host: host.to_string(),
                message: out.stderr.trim().to_string(),
            });
        }

        let line = out.stdout.trim();
        let (pid_str, log_path) = line.split_once('\t').unwrap_or((line, ""));
        let pid = pid_str.trim().parse::<u32>().ok();
        Ok(BgJobStatus {
            job_id: job_id.to_string(),
            state: "running".into(),
            pid,
            exit_code: None,
            log_path: log_path.to_string(),
        })
    }

    pub fn status(&self, host: &HostAlias, job_id: &JobId) -> Result<BgJobStatus> {
        let job_dir = format!("\"$HOME/.cache/darwin-bridge/jobs/{}\"", job_id.as_str());
        let script = format!(
            "dir={job_dir}; \
             if [ ! -d \"$dir\" ]; then printf 'not_found\\t\\t\\t%s/output.log\\n' \"$dir\"; exit 0; fi; \
             pid=\"$(cat \"$dir/pid\" 2>/dev/null || true)\"; \
             code=\"$(cat \"$dir/exit_code\" 2>/dev/null || true)\"; \
             if [ -n \"$code\" ]; then state=exited; \
             elif [ -n \"$pid\" ] && kill -0 \"$pid\" 2>/dev/null; then state=running; \
             else state=exited; fi; \
             printf '%s\\t%s\\t%s\\t%s/output.log\\n' \"$state\" \"$pid\" \"$code\" \"$dir\""
        );
        let out = self
            .transport
            .run_remote(host, &script, ExecOptions::default())?;
        if out.exit_code != 0 {
            return Err(BridgeError::SshExecution {
                host: host.to_string(),
                message: out.stderr.trim().to_string(),
            });
        }
        Ok(parse_status_line(job_id.as_str(), out.stdout.trim()))
    }

    pub fn logs(&self, host: &HostAlias, job_id: &JobId, tail_lines: usize) -> Result<String> {
        let tail = tail_lines.clamp(1, 5000);
        let log_expr = format!(
            "\"$HOME/.cache/darwin-bridge/jobs/{}/output.log\"",
            job_id.as_str()
        );
        let script = format!(
            "if [ -f {log_expr} ]; then tail -n {tail} -- {log_expr}; \
             else echo 'log file not found' >&2; exit 1; fi"
        );
        let out = self
            .transport
            .run_remote(host, &script, ExecOptions::default())?;
        if out.exit_code != 0 {
            return Err(BridgeError::SshExecution {
                host: host.to_string(),
                message: out.stderr.trim().to_string(),
            });
        }
        Ok(out.stdout)
    }

    pub fn stop(&self, host: &HostAlias, job_id: &JobId, force: bool) -> Result<bool> {
        let signal = if force { "-KILL" } else { "-TERM" };
        let pid_file = format!(
            "\"$HOME/.cache/darwin-bridge/jobs/{}/pid\"",
            job_id.as_str()
        );
        let script = format!(
            "if [ ! -f {pid_file} ]; then exit 2; fi; \
             pid=$(cat {pid_file}); \
             if [ -n \"$pid\" ] && kill -0 \"$pid\" 2>/dev/null; then kill {signal} \"$pid\"; echo stopped; \
             else echo already_stopped; fi"
        );
        let out = self
            .transport
            .run_remote(host, &script, ExecOptions::default())?;
        if out.exit_code == 2 {
            return Ok(false);
        }
        if out.exit_code != 0 {
            return Err(BridgeError::SshExecution {
                host: host.to_string(),
                message: out.stderr.trim().to_string(),
            });
        }
        Ok(out.stdout.trim() == "stopped")
    }

    pub fn list(&self, host: &HostAlias) -> Result<Vec<BgJobStatus>> {
        let root_quoted = posix_shell_quote(".cache/darwin-bridge/jobs")?;
        let script = format!(
            "root=\"$HOME/\"{root_quoted}; \
             if [ ! -d \"$root\" ]; then exit 0; fi; \
             for dir in \"$root\"/*; do \
               [ -d \"$dir\" ] || continue; \
               id=$(basename \"$dir\"); \
               pid=\"$(cat \"$dir/pid\" 2>/dev/null || true)\"; \
               code=\"$(cat \"$dir/exit_code\" 2>/dev/null || true)\"; \
               if [ -n \"$code\" ]; then state=exited; \
               elif [ -n \"$pid\" ] && kill -0 \"$pid\" 2>/dev/null; then state=running; \
               else state=exited; fi; \
               printf '%s\\t%s\\t%s\\t%s\\t%s/output.log\\n' \"$id\" \"$state\" \"$pid\" \"$code\" \"$dir\"; \
             done"
        );
        let out = self
            .transport
            .run_remote(host, &script, ExecOptions::default())?;
        if out.exit_code != 0 {
            return Err(BridgeError::SshExecution {
                host: host.to_string(),
                message: out.stderr.trim().to_string(),
            });
        }
        let mut jobs = Vec::new();
        for line in out.stdout.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let parts: Vec<&str> = trimmed.splitn(5, '\t').collect();
            if parts.len() < 5 {
                continue;
            }
            jobs.push(BgJobStatus {
                job_id: parts[0].to_string(),
                state: parts[1].to_string(),
                pid: parts[2].trim().parse::<u32>().ok(),
                exit_code: parts[3].trim().parse::<i32>().ok(),
                log_path: parts[4].to_string(),
            });
        }
        Ok(jobs)
    }
}

fn parse_status_line(job_id: &str, line: &str) -> BgJobStatus {
    let parts: Vec<&str> = line.splitn(4, '\t').collect();
    if parts.len() < 4 {
        return BgJobStatus {
            job_id: job_id.to_string(),
            state: "not_found".into(),
            pid: None,
            exit_code: None,
            log_path: String::new(),
        };
    }
    BgJobStatus {
        job_id: job_id.to_string(),
        state: parts[0].to_string(),
        pid: parts[1].trim().parse::<u32>().ok(),
        exit_code: parts[2].trim().parse::<i32>().ok(),
        log_path: parts[3].to_string(),
    }
}

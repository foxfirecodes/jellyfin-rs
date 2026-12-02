use anyhow::{Context, Result, anyhow, ensure};
use std::{
    process::{Command, Output, Stdio},
    time::Duration,
};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

pub async fn output(
    command: Command,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<Output> {
    ensure!(!cancel.is_cancelled(), "media tool cancelled");
    let mut child = tokio::process::Command::from(command)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("start media tool")?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let mut out = Vec::new();
    let mut err = Vec::new();
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(anyhow!("media tool cancelled")),
        _ = tokio::time::sleep(timeout) => Err(anyhow!("media tool timed out")),
        output = async { tokio::try_join!(child.wait(), stdout.read_to_end(&mut out), stderr.read_to_end(&mut err)) } => {
            output.map(|(status, _, _)| Output { status, stdout: out, stderr: err }).map_err(Into::into)
        }
    };
    if result.is_err() {
        child.kill().await.context("stop and reap media tool")?;
    }
    result
}

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::error::Error;
use std::process::Stdio;

use tokio::io::{AsyncBufReadExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout, Command};

type TestResult = Result<(), Box<dyn Error>>;

fn command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_full-app"));
    command
        .env("ADDRESS", "127.0.0.1:0")
        .env("DATABASE_URL", "sqlite::memory:")
        .env("TOKIO_WORKER_THREADS", "2")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

async fn wait_for_address(
    lines: &mut Lines<BufReader<ChildStdout>>,
) -> Result<String, Box<dyn Error>> {
    while let Some(line) = lines.next_line().await? {
        if let Some((_, address)) = line.split_once("serving address=") {
            return Ok(address.to_owned());
        }
    }
    Err("the server stopped before serving".into())
}

async fn start() -> Result<(Child, Lines<BufReader<ChildStdout>>, String), Box<dyn Error>> {
    let mut child = command().spawn()?;
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let address = wait_for_address(&mut lines).await?;
    Ok((child, lines, address))
}

#[tokio::test]
async fn serves_with_the_settings_from_its_environment() -> TestResult {
    let (_child, _lines, address) = start().await?;

    let response = reqwest::get(format!("http://{address}/utils/health-check")).await?;

    assert_eq!(response.text().await?, "true");
    Ok(())
}

#[tokio::test]
async fn exits_naming_a_setting_that_does_not_parse() -> TestResult {
    let output = command()
        .env("DATABASE_MAX_CONNECTIONS", "none")
        .output()
        .await?;

    assert!(!output.status.success());
    assert_eq!(
        String::from_utf8(output.stderr)?.trim_end(),
        concat!(
            r#"Error: SettingsError { name: "DATABASE_MAX_CONNECTIONS", value: "none", "#,
            r#"expected: "a number above 0" }"#
        )
    );
    Ok(())
}

// docker stop sends SIGTERM, then kills the process if it has not stopped after 10 seconds
#[cfg(unix)]
#[tokio::test]
async fn stops_gracefully_on_sigterm() -> TestResult {
    let (mut child, _lines, _) = start().await?;

    // the shell's own kill, since not every system has a kill executable
    let killed = Command::new("sh")
        .args(["-c", &format!("kill -TERM {}", child.id().unwrap())])
        .status()
        .await?;
    let status = child.wait().await?;

    assert!(killed.success());
    assert!(status.success(), "{status}");
    Ok(())
}

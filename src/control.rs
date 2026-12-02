use anyhow::{Context, Result, ensure};
use reqwest::{Url, blocking::Client};
use serde::{Deserialize, Serialize};
use std::{io::Read, time::Duration};
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Bug,
    Parity,
    Request,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Project {
    Desktop,
    Android,
    Server,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Report {
    pub submission: Uuid,
    pub kind: Kind,
    pub project: Project,
    pub title: String,
    pub description: String,
    pub client_build: String,
    pub device: String,
    pub screen: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screenshot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace: Option<PlaybackTrace>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlaybackTrace {
    version: u8,
    events: Vec<PlaybackEvent>,
    current: std::collections::BTreeMap<String, u32>,
    last_background_ms: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    startup: Option<Vec<StartupTraceEvent>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_sessions: Option<Vec<PreviousPlaybackTrace>>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PreviousPlaybackTrace {
    checkpoint_ago_ms: u32,
    events: Vec<PlaybackEvent>,
    current: std::collections::BTreeMap<String, u32>,
    last_background_ms: u32,
    startup: Vec<StartupTraceEvent>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct StartupTraceEvent {
    phase: u8,
    elapsed_ms: u32,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PlaybackEvent {
    event: String,
    ago_ms: u32,
    value: i32,
}

pub fn origin(address: &str) -> Result<Url> {
    let message = "Enter the HTTP or HTTPS origin of your control server.";
    let url = Url::parse(address.trim()).map_err(|_| anyhow::anyhow!(message))?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.host().is_some()
            && url.port() != Some(0)
            && url.path() == "/"
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        message,
    );
    Ok(url)
}

pub fn send_report(origin: &Url, mut report: Report) -> Result<u64> {
    report.title = report.title.trim().to_owned();
    report.description = report.description.trim().to_owned();
    ensure!(!report.title.is_empty(), "Enter a title.");
    ensure!(
        report.title.chars().count() <= 140,
        "The title must be 140 characters or fewer."
    );
    ensure!(
        report.description.chars().count() <= 8000,
        "The description must be 8000 characters or fewer."
    );

    let client = Client::builder()
        .connect_timeout(Duration::from_secs(6))
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let response = client
        .post(origin.join("api/reports")?)
        .json(&report)
        .send()
        .context("Could not reach the control server")?;
    let status = response.status();
    ensure!(
        status.is_success(),
        "Control server returned HTTP {status}."
    );
    let mut bytes = Vec::new();
    response.take(32_769).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= 32_768,
        "The control server response was too large."
    );
    #[derive(Deserialize)]
    struct Created {
        id: u64,
    }
    let Created { id } =
        serde_json::from_slice(&bytes).context("The control server did not return a ticket ID")?;
    ensure!(id > 0, "The control server did not return a ticket ID.");
    Ok(id)
}

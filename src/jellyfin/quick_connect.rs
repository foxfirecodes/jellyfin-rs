use super::{Authentication, Client, read, read_json, send_response};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Error, StatusCode, blocking::RequestBuilder};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Offer {
    code: String,
    secret: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Status {
    authenticated: bool,
}

#[derive(Clone)]
pub struct Request {
    client: Client,
    pub code: String,
    secret: String,
}

pub enum Poll {
    Waiting,
    Approved,
    Reconnecting,
}

impl Request {
    pub fn start(server: &str, device_id: Uuid) -> Result<Self> {
        let client = Client::new(server, device_id)?;
        let response = request(client.get(&["QuickConnect", "Enabled"]))?;
        ensure!(
            response.status() != StatusCode::NOT_FOUND,
            "Quick Connect is unavailable on this server"
        );
        ensure!(
            read_json::<bool>(send_response(response)?)?,
            "Quick Connect is disabled on this server"
        );
        let response = request(client.post_request(&["QuickConnect", "Initiate"]))?;
        let offer: Offer = read_json(send_response(response)?)?;
        ensure!(
            valid_code(&offer.code) && !offer.secret.is_empty(),
            "Jellyfin returned an invalid Quick Connect request"
        );
        Ok(Self {
            client,
            code: offer.code,
            secret: offer.secret,
        })
    }

    pub fn poll(&self) -> Result<Poll> {
        let response = request(
            self.client
                .get(&["QuickConnect", "Connect"])
                .query(&[("secret", &self.secret)]),
        );
        let response = match response {
            Ok(response) => response,
            Err(error) if error.is::<Error>() => return Ok(Poll::Reconnecting),
            Err(error) => return Err(error),
        };
        match response.status() {
            StatusCode::NOT_FOUND => bail!("This Quick Connect code has expired"),
            StatusCode::UNAUTHORIZED => bail!("Quick Connect is disabled on this server"),
            status if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS => {
                return Ok(Poll::Reconnecting);
            }
            _ => {}
        }
        let status: Status = read_json(send_response(response)?)?;
        Ok(if status.authenticated {
            Poll::Approved
        } else {
            Poll::Waiting
        })
    }

    pub fn redeem(self) -> Result<(Client, String)> {
        let auth: Authentication = read(self.client.post(
            &["Users", "AuthenticateWithQuickConnect"],
            &json!({"Secret": self.secret}),
        ))
        .context("Quick Connect sign-in failed. Request a new code to try again")?;
        self.client.authenticated(auth)
    }
}

impl Client {
    pub fn approve_quick_connect(&self, code: &str) -> Result<()> {
        let code = code.trim();
        ensure!(valid_code(code), "Enter the six-digit Quick Connect code");
        let response = request(
            self.post_request(&["QuickConnect", "Authorize"])
                .query(&[("code", code)]),
        )?;
        if response.status() != StatusCode::NOT_FOUND
            && read_json::<bool>(send_response(response)?)?
        {
            return Ok(());
        }
        bail!("Jellyfin couldn't approve that code. Check the code or request a new one")
    }
}

fn valid_code(code: &str) -> bool {
    code.len() == 6 && code.bytes().all(|digit| digit.is_ascii_digit())
}

fn request(request: RequestBuilder) -> Result<reqwest::blocking::Response> {
    request
        .send()
        .map_err(Error::without_url)
        .context("Quick Connect request failed")
}

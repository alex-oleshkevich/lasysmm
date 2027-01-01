use std::io::{self, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use reqwest::Url;
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;

use crate::settings::AcpKind;

pub(super) const ADDRESS: &str = "LASYSMM_AGENT_BROWSER";
const MAX_URL_BYTES: usize = 8192;

pub(super) struct Browser {
    listener: TcpListener,
    token: String,
    dir: PathBuf,
}

impl Browser {
    pub(super) async fn start(profile: &Path) -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let mut secret = [0u8; 24];
        getrandom::fill(&mut secret).map_err(io::Error::other)?;
        let token = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, secret);
        let dir = profile.join(format!("browser-{token}"));
        std::fs::create_dir(&dir)?;
        let browser = Self { listener, token, dir };
        let exe = std::env::current_exe()?;
        std::os::unix::fs::symlink(&exe, browser.dir.join("xdg-open"))?;
        Ok(browser)
    }

    pub(super) fn environment(&self) -> io::Result<String> {
        Ok(format!("{} {} {}", self.listener.local_addr()?, self.token, self.dir.display()))
    }

    pub(super) async fn serve(&self, kind: AcpKind) -> io::Result<()> {
        let (stream, _) = self.listener.accept().await?;
        let mut message = Vec::new();
        tokio::time::timeout(
            Duration::from_secs(2),
            stream.take((MAX_URL_BYTES + 100) as u64).read_to_end(&mut message),
        )
        .await??;
        let message = std::str::from_utf8(&message).map_err(invalid)?;
        let (token, url) = message.split_once('\n').ok_or_else(|| invalid(()))?;
        if token != self.token {
            return Err(invalid(()));
        }
        open(kind, url).await
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn invalid(_: impl Sized) -> io::Error {
    io::Error::from(io::ErrorKind::InvalidInput)
}

pub(super) async fn open(kind: AcpKind, address: &str) -> io::Result<()> {
    if address.len() > MAX_URL_BYTES || address.chars().any(char::is_control) {
        return Err(invalid(()));
    }
    let url = Url::parse(address).map_err(invalid)?;
    let allowed = match (kind, url.scheme(), url.host_str()) {
        (AcpKind::Antigravity, "http", Some("127.0.0.1" | "localhost")) => {
            url.port().is_some() && url.path() == "/onboarding"
        }
        (AcpKind::Grok, "https", Some("accounts.x.ai")) => {
            url.port().is_none() && url.path() == "/oauth2/device"
        }
        (AcpKind::Muse, "https", Some("auth.meta.com")) => {
            url.port().is_none() && url.path() == "/oauth/device/"
        }
        _ => false,
    };
    if !allowed || !url.username().is_empty() || url.password().is_some() {
        return Err(invalid(()));
    }
    let status = tokio::process::Command::new("/usr/bin/xdg-open")
        .arg(url.as_str())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .status()
        .await?;
    if status.success() { Ok(()) } else { Err(io::Error::other("browser did not open")) }
}

pub(super) fn forward() -> io::Result<()> {
    let env = std::env::var(ADDRESS).map_err(invalid)?;
    let mut fields = env.splitn(3, ' ');
    let addr: SocketAddr = fields.next().ok_or_else(|| invalid(()))?.parse().map_err(invalid)?;
    let token = fields.next().ok_or_else(|| invalid(()))?;
    let url = std::env::args().nth(1).ok_or_else(|| invalid(()))?;
    if !addr.ip().is_loopback() || url.len() > MAX_URL_BYTES {
        return Err(invalid(()));
    }
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    write!(stream, "{token}\n{url}")
}

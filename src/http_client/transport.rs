use anyhow::{Context, Result, anyhow};
use bytes::Bytes;
use http::{Method, Request, Response};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::client::conn;
use hyper_util::rt::TokioIo;
use serde::de::DeserializeOwned;
use tokio::net::TcpStream;

/// Low-level HTTP transport for making requests to the runr API.
pub struct HttpTransport {
    base: String,
}

impl HttpTransport {
    pub fn new(base: String) -> Self {
        Self { base }
    }

    /// Connect, handshake, build a single HTTP request and return the raw response.
    async fn send_request(
        &self,
        method: Method,
        path: &str,
        content_type: Option<&str>,
        body: Full<Bytes>,
    ) -> Result<Response<Incoming>> {
        let (host, port) = parse_http_host_port(&self.base)?;
        let stream = TcpStream::connect((host.as_str(), port))
            .await
            .with_context(|| format!("connect to {}:{}", host, port))?;
        let io = TokioIo::new(stream);
        let (mut sender, conn) = conn::http1::handshake(io).await.context("http handshake")?;
        tokio::spawn(async move {
            let _ = conn.await;
        });
        let uri = format!("{}{}", self.base, path);
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(ct) = content_type {
            builder = builder.header("content-type", ct);
        }
        let req = builder.body(body).context("build request")?;
        sender.send_request(req).await.context("send request")
    }

    /// Make a GET request and expect JSON response.
    pub async fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.request_json(Method::GET, path, None::<&[u8]>).await
    }

    /// Make a GET request and expect 2xx status (no body parsing).
    pub async fn get_ok(&self, path: &str) -> Result<()> {
        let resp = self
            .send_request(
                Method::GET,
                path,
                Some("application/json"),
                Full::new(Bytes::new()),
            )
            .await?;
        let status = resp.status();
        if !status.is_success() {
            return Err(anyhow!("http {}", status.as_u16()));
        }
        Ok(())
    }

    /// Make a POST request with JSON body and expect JSON response.
    pub async fn post_json<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &impl serde::Serialize,
    ) -> Result<T> {
        let bytes = serde_json::to_vec(body).context("serialize request body")?;
        self.request_json(Method::POST, path, Some(bytes.as_slice()))
            .await
    }

    /// Make a DELETE request and expect JSON response.
    pub async fn delete_json<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.request_json(Method::DELETE, path, None::<&[u8]>).await
    }

    /// Make a GET request and return text response.
    pub async fn get_text(&self, path: &str) -> Result<String> {
        let bytes = self.get_bytes(path).await?;
        String::from_utf8(bytes).context("decode response as utf-8")
    }

    /// Make a GET request and return raw bytes.
    pub async fn get_bytes(&self, path: &str) -> Result<Vec<u8>> {
        let resp = self
            .send_request(Method::GET, path, None, Full::new(Bytes::new()))
            .await?;
        let status = resp.status();
        let bytes = resp
            .into_body()
            .collect()
            .await
            .context("read response body")?
            .to_bytes();
        if !status.is_success() {
            let txt = String::from_utf8_lossy(&bytes).to_string();
            return Err(anyhow!("http {}: {}", status.as_u16(), txt));
        }
        Ok(bytes.to_vec())
    }

    /// Generic HTTP request with JSON response.
    pub async fn request_json<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<T> {
        let full_body = match body {
            Some(b) => Full::from(Bytes::copy_from_slice(b)),
            None => Full::new(Bytes::new()),
        };
        let resp = self
            .send_request(method, path, Some("application/json"), full_body)
            .await?;
        let status = resp.status();
        let bytes = resp
            .into_body()
            .collect()
            .await
            .context("read response body")?
            .to_bytes();
        if !status.is_success() {
            let txt = String::from_utf8_lossy(&bytes).to_string();
            return Err(anyhow!("http {}: {}", status.as_u16(), txt));
        }
        serde_json::from_slice::<T>(&bytes).context("decode response json")
    }
}

fn parse_http_host_port(base: &str) -> Result<(String, u16)> {
    // Expects http://host:port or http://host
    let b = base
        .strip_prefix("http://")
        .or_else(|| base.strip_prefix("https://"))
        .ok_or_else(|| anyhow!("unsupported scheme in API base"))?;

    let hp = b.split('/').next().unwrap_or(b);
    let (host, port) = match hp.split_once(':') {
        Some((h, p)) => {
            let port: u16 = p.parse().context("parse port")?;
            (h.to_string(), port)
        }
        None => (hp.to_string(), 80),
    };
    Ok((host, port))
}

/// URL escape helper (minimal implementation).
pub fn url_escape(s: &str) -> String {
    // Minimal: only replace spaces; sufficient for names like nginx.service
    s.replace(' ', "%20")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_host_port_should_work() {
        let (h, p) = parse_http_host_port("http://localhost:8080").unwrap();
        assert_eq!(h, "localhost");
        assert_eq!(p, 8080);

        let (h, p) = parse_http_host_port("http://127.0.0.1").unwrap();
        assert_eq!(h, "127.0.0.1");
        assert_eq!(p, 80);
    }

    #[test]
    fn url_escape_should_replace_spaces() {
        assert_eq!(url_escape("a b"), "a%20b");
    }
}

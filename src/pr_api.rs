#![allow(dead_code)]

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

const API_BASE: &str = "api.pr.social";
const API_PORT: u16 = 443;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrApiConfig {
    pub api_token: String,
    pub ig_username: String,
}

#[derive(Debug, Deserialize)]
pub struct GetOrderResponse {
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub retry_after: Option<u64>,
    pub response: Option<OrderData>,
}

#[derive(Debug, Deserialize)]
pub struct OrderData {
    pub id: u64,
    pub url: String,
    pub service_id: u32,
    pub platform: String,
    pub action: String,
    pub reward: f64,
    #[serde(default)]
    pub retry_after: u64,
}

#[derive(Debug, Deserialize)]
pub struct CheckResponse {
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub ok: Option<bool>,
    #[serde(default)]
    pub reward: Option<f64>,
    #[serde(default)]
    pub status: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ServicesResponse {
    #[serde(default)]
    pub error: Option<String>,
    pub services: Option<Vec<ServiceInfo>>,
}

#[derive(Debug, Deserialize)]
pub struct ServiceInfo {
    pub id: u32,
    pub name: String,
    pub platform: String,
    pub action: String,
    pub available: u32,
    pub rate: f64,
    #[serde(default)]
    pub delay: u64,
}

/// Panggil PR.social API via HTTPS (manual TLS handshake untuk portable)
fn api_get(path: &str, timeout_ms: u64) -> Result<String, String> {
    let addr = format!("{}:{}", API_BASE, API_PORT);
    let stream = TcpStream::connect_timeout(
        &addr.parse().map_err(|e| format!("Parse addr: {}", e))?,
        Duration::from_millis(timeout_ms),
    )
    .map_err(|e| format!("Connect: {}", e))?;

    stream
        .set_read_timeout(Some(Duration::from_millis(timeout_ms)))
        .ok();
    stream
        .set_write_timeout(Some(Duration::from_millis(timeout_ms)))
        .ok();

    // Simple HTTPS via native-tls (sudah ada di wry dependencies)
    use native_tls::TlsConnector;
    let connector = TlsConnector::new().map_err(|e| format!("TLS init: {}", e))?;
    let mut stream = connector
        .connect(API_BASE, stream)
        .map_err(|e| format!("TLS handshake: {}", e))?;

    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
        path, API_BASE
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("Write: {}", e))?;

    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .map_err(|e| format!("Read: {}", e))?;

    let response_str = String::from_utf8_lossy(&response);
    let body = response_str
        .split("\r\n\r\n")
        .nth(1)
        .ok_or("No body")?
        .to_string();

    Ok(body)
}

/// Ambil daftar service yang available (Instagram Follow)
pub fn get_services(api_token: &str) -> Result<Vec<ServiceInfo>, String> {
    let path = format!("/api/v1/services?api_token={}", api_token);
    let body = api_get(&path, 5000)?;

    let parsed: ServicesResponse =
        serde_json::from_str(&body).map_err(|e| format!("Parse services: {}", e))?;

    if let Some(err) = parsed.error {
        return Err(err);
    }

    parsed.services.ok_or_else(|| "No services".to_string())
}

/// Ambil 1 tugas Instagram Follow untuk 1 akun
pub fn get_order(api_token: &str, service_id: u32, ig_username: &str) -> Result<OrderData, String> {
    let path = format!(
        "/api/v1/getOrder?api_token={}&service_id={}&account_identity={}",
        api_token, service_id, ig_username
    );
    let body = api_get(&path, 5000)?;

    let parsed: GetOrderResponse =
        serde_json::from_str(&body).map_err(|e| format!("Parse order: {}", e))?;

    if let Some(err) = parsed.error {
        return Err(format!("{} (retry_after: {:?}s)", err, parsed.retry_after));
    }

    parsed.response.ok_or_else(|| "No order data".to_string())
}

/// Lapor tugas selesai (follow/like sudah dilakukan)
pub fn check_order(api_token: &str, order_id: u64, ig_username: &str) -> Result<CheckResponse, String> {
    let path = format!(
        "/api/v1/check?api_token={}&order_id={}&account_identity={}",
        api_token, order_id, ig_username
    );
    let body = api_get(&path, 5000)?;

    let parsed: CheckResponse =
        serde_json::from_str(&body).map_err(|e| format!("Parse check: {}", e))?;

    Ok(parsed)
}

/// Ignore order (tidak bisa/tidak mau kerjakan)
pub fn ignore_order(api_token: &str, order_id: u64, ig_username: &str) -> Result<(), String> {
    let path = format!(
        "/api/v1/ignore?api_token={}&order_id={}&account_identity={}",
        api_token, order_id, ig_username
    );
    let body = api_get(&path, 3000)?;

    let parsed: HashMap<String, serde_json::Value> =
        serde_json::from_str(&body).map_err(|e| format!("Parse ignore: {}", e))?;

    if let Some(err) = parsed.get("error") {
        return Err(err.as_str().unwrap_or("unknown").to_string());
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_api_connection() {
        // Test koneksi ke PR.social API (tanpa token valid)
        let result = api_get("/api/v1/health", 3000);
        // Health endpoint mungkin tidak ada, tapi harus connect
        assert!(result.is_ok() || result.unwrap_err().contains("404"));
    }
}

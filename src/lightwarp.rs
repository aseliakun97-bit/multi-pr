use crate::profile;
use serde::Serialize;
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Serialize, Default)]
pub struct TunnelSlotInfo {
    pub index: usize,
    pub port: u16,
    pub healthy: bool,
    pub exit_ip: String,
    pub colo: String,
    pub latency_ms: u64,
    pub duplicate: bool,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct WarpStatus {
    pub available: bool,
    pub running: bool,
    pub count: usize,
    pub healthy: usize,
    pub unique_ips: usize,
    pub slots: Vec<TunnelSlotInfo>,
    pub message: String,
}

pub struct LightWarpManager {
    child: Option<Child>,
    target_count: usize,
    /// Auto-heal IP kembar: port -> (jumlah percobaan, waktu percobaan terakhir)
    dup_retry: HashMap<u16, (u32, Instant)>,
}

impl LightWarpManager {
    pub fn new() -> Self {
        Self {
            child: None,
            target_count: 0,
            dup_retry: HashMap::new(),
        }
    }

    pub fn exe_path() -> Option<PathBuf> {
        let mut candidates = Vec::new();
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.join("lightwarp.exe"));
            }
        }
        if cfg!(debug_assertions) {
            candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor").join("lightwarp.exe"));
            candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("lightwarp.exe"));
        }
        candidates.into_iter().find(|p| p.exists())
    }

    pub fn is_available() -> bool {
        Self::exe_path().is_some()
    }

    fn work_dir() -> PathBuf {
        let dir = profile::data_root().join("lightwarp");
        let _ = fs::create_dir_all(&dir);
        dir
    }

    fn write_config(count: usize) -> std::io::Result<PathBuf> {
        let dir = Self::work_dir();
        let cfg_path = dir.join("config.yaml");
        let yaml = format!(
            "data_dir: ./data\ncount: {}\nlisten: 127.0.0.1\nlog_level: warn\nsocks_base_port: 40001\nhttp_base_port: 0\npool:\n  socks: \"\"\n  http: \"\"\nunique_ip:\n  enabled: true\n  attempts: 4\n  replace_accounts: true\n  new_accounts_per_hour: 4\napi:\n  listen: 127.0.0.1:9090\nwarp:\n  auto_register: true\ntunnel:\n  transport: wireguard\n  scan_on_start: true\n",
            count.max(1)
        );
        fs::write(&cfg_path, yaml)?;
        Ok(cfg_path)
    }

    pub fn ensure_started(&mut self, desired_count: usize) -> Result<(), String> {
        let count = desired_count.max(2);
        if let Some(child) = &mut self.child {
            if let Ok(None) = child.try_wait() {
                if self.target_count >= count {
                    return Ok(());
                }
                let _ = child.kill();
                let _ = child.wait();
                self.child = None;
            } else {
                self.child = None;
            }
        }

        // Jika sudah ada daemon LightWarp eksternal yang listening di 9090, pakai saja —
        // tapi hanya kalau jumlah tunnel-nya sudah cukup untuk semua akun.
        if self.child.is_none() && poll_api_status().running {
            let cur = poll_api_status();
            if cur.count >= count {
                self.target_count = count;
                return Ok(());
            }
            // Daemon luar kurang tunnel → matikan dulu supaya kita bisa start ulang dengan jumlah penuh.
            let _ = std::process::Command::new("taskkill")
                .args(["/F", "/IM", "lightwarp.exe"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            std::thread::sleep(Duration::from_millis(500));
        }

        let exe = Self::exe_path().ok_or_else(|| "lightwarp.exe tidak ditemukan".to_string())?;
        let cfg = Self::write_config(count).map_err(|e| format!("Gagal tulis config: {}", e))?;
        let work_dir = Self::work_dir();

        let child = Command::new(exe)
            .arg("run")
            .arg("-c")
            .arg(&cfg)
            .current_dir(&work_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("Gagal menjalankan lightwarp.exe: {}", e))?;

        self.child = Some(child);
        self.target_count = count;
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.target_count = 0;
    }

    /// Auto-heal IP kembar antar tunnel LightWarp.
    /// Rotate endpoint dulu (murah), lalu replace akun kalau masih kembar.
    /// `busy_ports`: port milik akun yang sedang terbuka — jangan diganggu (fail-closed).
    /// Return Some((port, aksi)) kalau ada aksi yang dikirim ke API.
    pub fn heal_duplicates(
        &mut self,
        status: &WarpStatus,
        busy_ports: &[u16],
    ) -> Option<(u16, &'static str)> {
        if !status.running || status.slots.is_empty() {
            self.dup_retry.clear();
            return None;
        }

        // Slot pertama yang memiliki suatu IP dipertahankan; sisanya dianggap kembar.
        let mut seen: HashMap<&str, ()> = HashMap::new();
        let mut dups: Vec<TunnelSlotInfo> = Vec::new();
        for s in &status.slots {
            if !s.healthy || s.exit_ip.is_empty() {
                continue;
            }
            if seen.insert(s.exit_ip.as_str(), ()).is_some() {
                dups.push(s.clone());
            }
        }
        if dups.is_empty() {
            self.dup_retry.clear();
            return None;
        }

        let dup_ports: Vec<u16> = dups.iter().map(|s| s.port).collect();
        self.dup_retry.retain(|p, _| dup_ports.contains(p));

        for s in &dups {
            if busy_ports.contains(&s.port) {
                continue; // akun sedang aktif → jangan putus tunnel-nya
            }
            let now = Instant::now();
            let entry = self.dup_retry.entry(s.port).or_insert((
                0,
                now.checked_sub(Duration::from_secs(60)).unwrap_or(now),
            ));
            // Beri LightWarp waktu health-check sebelum aksi berikutnya.
            let wait = if entry.0 < 2 { 12 } else { 35 };
            if now.duration_since(entry.1) < Duration::from_secs(wait) {
                continue;
            }
            if entry.0 >= 8 {
                // Sudah 8 percobaan → biar LightWarp retry sendiri (30m..12h).
                if now.duration_since(entry.1) < Duration::from_secs(600) {
                    continue;
                }
                entry.0 = 0;
            }
            let (action, path) = if entry.0 < 2 {
                ("rotate", format!("/api/slots/{}/rotate", s.index))
            } else {
                ("replace", format!("/api/slots/{}/replace", s.index))
            };
            entry.0 += 1;
            entry.1 = now;
            if api_post(&path) {
                return Some((s.port, action));
            }
        }
        None
    }

    /// Permintaan manual "Ganti IP" untuk 1 port: replace akun (jatuh ke rotate bila gagal).
    pub fn rotate_port(&mut self, port: u16) -> Result<String, String> {
        let st = poll_api_status();
        if !st.running {
            return Err("WARP belum aktif.".to_string());
        }
        let Some(slot) = st.slots.iter().find(|s| s.port == port) else {
            return Err(format!("Tunnel port {} tidak ditemukan.", port));
        };
        let replaced = api_post(&format!("/api/slots/{}/replace", slot.index));
        if !replaced && !api_post(&format!("/api/slots/{}/rotate", slot.index)) {
            return Err(format!("Gagal minta IP baru untuk port {}.", port));
        }
        self.dup_retry.remove(&port);
        Ok(format!("Permintaan IP baru port {} dikirim (tunggu ~10-20 dtk).", port))
    }

    pub fn status(&mut self) -> WarpStatus {
        let available = Self::is_available();
        if let Some(child) = &mut self.child {
            if let Ok(Some(_)) = child.try_wait() {
                self.child = None;
            }
        }
        let mut st = poll_api_status();
        st.available = available;
        if !st.running {
            st.message = if self.child.is_some() {
                "Memulai WARP...".to_string()
            } else if available {
                "WARP Mati".to_string()
            } else {
                "lightwarp.exe tidak ada".to_string()
            };
        }
        st
    }
}

impl Drop for LightWarpManager {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Kirim POST polos ke REST API LightWarp (127.0.0.1:9090). True jika dijawab 2xx.
fn api_post(path: &str) -> bool {
    let addr: SocketAddr = "127.0.0.1:9090".parse().unwrap();
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(350)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1200)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(450)));
    let req = format!(
        "POST {} HTTP/1.1\r\nHost: 127.0.0.1:9090\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        path
    );
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 80];
    match stream.read(&mut buf) {
        Ok(n) if n > 0 => {
            let head = String::from_utf8_lossy(&buf[..n]);
            head.starts_with("HTTP/1.1 2") || head.starts_with("HTTP/1.0 2")
        }
        _ => false,
    }
}

/// Decode isi body HTTP dengan Transfer-Encoding: chunked.
fn decode_chunked(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < raw.len() {
        let Some(rel) = raw[i..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let line = String::from_utf8_lossy(&raw[i..i + rel]);
        let size_hex = line.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(size_hex, 16) else {
            break;
        };
        i += rel + 2;
        if size == 0 {
            break;
        }
        let end = (i + size).min(raw.len());
        out.extend_from_slice(&raw[i..end]);
        // lewati CRLF setelah data chunk
        i = (end + 2).min(raw.len());
    }
    out
}

pub fn poll_api_status() -> WarpStatus {
    let addr: SocketAddr = "127.0.0.1:9090".parse().unwrap();
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(350)) else {
        return WarpStatus::default();
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(450)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(450)));

    let req = "GET /api/status HTTP/1.1\r\nHost: 127.0.0.1:9090\r\nConnection: close\r\n\r\n";
    if stream.write_all(req.as_bytes()).is_err() {
        return WarpStatus::default();
    }

    let mut raw = String::new();
    if stream.read_to_string(&mut raw).is_err() {
        return WarpStatus::default();
    }
    let Some((headers, body)) = raw.split_once("\r\n\r\n") else {
        return WarpStatus::default();
    };
    // Go net/http memakai Transfer-Encoding: chunked untuk body besar (>~2 KB, mis. 3+ slot).
    // Harus didecode dulu sebelum di-parse JSON, kalau tidak parse selalu gagal.
    let body_text: String = if headers.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        String::from_utf8_lossy(&decode_chunked(body.as_bytes())).into_owned()
    } else {
        body.trim().to_string()
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(body_text.trim()) else {
        return WarpStatus::default();
    };

    let count = val.get("count").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let healthy = val.get("healthy").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let unique_ips = val.get("unique_exit_ips").and_then(|v| v.as_u64()).unwrap_or(0) as usize;

    let mut ip_counts: HashMap<String, usize> = HashMap::new();
    let mut raw_slots = Vec::new();
    if let Some(arr) = val.get("slots").and_then(|v| v.as_array()) {
        for item in arr {
            let index = item.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let socks = item.get("socks").and_then(|v| v.as_str()).unwrap_or("");
            let port = socks
                .rsplit(':')
                .next()
                .and_then(|p| p.parse::<u16>().ok())
                .unwrap_or((40000 + index) as u16);
            let slot_healthy = item.get("healthy").and_then(|v| v.as_bool()).unwrap_or(false);
            let exit_ip = item
                .get("exit_ip")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let colo = item
                .get("colo")
                .or_else(|| item.get("country"))
                .or_else(|| item.get("location"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let latency_ms = item.get("latency_ms").and_then(|v| v.as_u64()).unwrap_or(0);
            if slot_healthy && !exit_ip.is_empty() {
                *ip_counts.entry(exit_ip.clone()).or_insert(0) += 1;
            }
            raw_slots.push(TunnelSlotInfo {
                index,
                port,
                healthy: slot_healthy,
                exit_ip,
                colo,
                latency_ms,
                duplicate: false,
            });
        }
    }

    for s in &mut raw_slots {
        if !s.exit_ip.is_empty() && ip_counts.get(&s.exit_ip).copied().unwrap_or(0) > 1 {
            s.duplicate = true;
        }
    }

    WarpStatus {
        available: true,
        running: true,
        count,
        healthy,
        unique_ips,
        slots: raw_slots,
        message: format!("{}/{} OK ({} IP unik)", healthy, count, unique_ips),
    }
}

/// Pilih port LightWarp berikutnya yang belum dipakai profil lain (auto-assign).
/// Urutan: slot LightWarp yang sedang aktif dulu, lalu fallback 40001..40050.
pub fn next_free_port(profiles: &[profile::Profile], status: &WarpStatus) -> Option<u16> {
    let used: Vec<u16> = profiles
        .iter()
        .filter(|p| p.proxy_type == "socks5")
        .filter(|p| {
            let h = p.proxy_host.trim();
            h == "127.0.0.1" || h == "localhost"
        })
        .filter_map(|p| p.proxy_port.trim().parse::<u16>().ok())
        .collect();

    let mut candidates: Vec<u16> = status.slots.iter().map(|s| s.port).collect();
    for offset in 0..50u16 {
        let port = 40001 + offset;
        if !candidates.contains(&port) {
            candidates.push(port);
        }
    }
    candidates.into_iter().find(|p| !used.contains(p))
}

/// Map LightWarp slot `colo` (IATA airport code) / `country` to matching IANA timezone & locale.
pub fn timezone_for_colo(colo: &str) -> Option<(&'static str, &'static str)> {
    match colo.trim().to_ascii_uppercase().as_str() {
        "CGK" | "SUB" | "BDO" | "JOG" | "KNO" | "PLM" | "ID" => Some(("Asia/Jakarta", "id-ID")),
        "DPS" | "UPG" | "BPN" | "MDC" => Some(("Asia/Makassar", "id-ID")),
        "DJJ" | "AMQ" => Some(("Asia/Jayapura", "id-ID")),
        "SIN" | "SG" => Some(("Asia/Singapore", "en-SG")),
        "KUL" | "PEN" | "JHB" | "BKI" | "KCH" | "MY" => Some(("Asia/Kuala_Lumpur", "en-MY")),
        "BKK" | "CNX" | "TH" => Some(("Asia/Bangkok", "th-TH")),
        "SGN" | "HAN" | "VN" => Some(("Asia/Ho_Chi_Minh", "vi-VN")),
        "MNL" | "CEB" | "PH" => Some(("Asia/Manila", "en-PH")),
        "HKG" | "HK" => Some(("Asia/Hong_Kong", "zh-HK")),
        "TPE" | "KHH" | "TW" => Some(("Asia/Taipei", "zh-TW")),
        "NRT" | "HND" | "KIX" | "FUK" | "OKA" | "JP" => Some(("Asia/Tokyo", "ja-JP")),
        "ICN" | "PUS" | "KR" => Some(("Asia/Seoul", "ko-KR")),
        "SYD" | "MEL" | "BNE" | "AU" => Some(("Australia/Sydney", "en-AU")),
        "PER" => Some(("Australia/Perth", "en-AU")),
        "LHR" | "MAN" | "GB" | "UK" => Some(("Europe/London", "en-GB")),
        "AMS" | "NL" => Some(("Europe/Amsterdam", "nl-NL")),
        "FRA" | "MUC" | "BER" | "DE" => Some(("Europe/Berlin", "de-DE")),
        "CDG" | "MRS" | "FR" => Some(("Europe/Paris", "fr-FR")),
        "IAD" | "JFK" | "EWR" | "ATL" | "MIA" | "BOS" | "ORD" => Some(("America/New_York", "en-US")),
        "LAX" | "SJC" | "SFO" | "SEA" | "LAS" => Some(("America/Los_Angeles", "en-US")),
        "DFW" | "IAH" => Some(("America/Chicago", "en-US")),
        _ => None,
    }
}

/// Resolve timezone & locale for a profile: explicit profile setting wins;
/// if empty ("Auto"), infer from the matching LightWarp slot's `colo`.
pub fn resolve_warp_tz_locale(
    proxy_type: &str,
    proxy_host: &str,
    proxy_port: &str,
    explicit_tz: &str,
    explicit_locale: &str,
    status: &WarpStatus,
) -> (String, String) {
    let mut tz = explicit_tz.trim().to_string();
    let mut loc = explicit_locale.trim().to_string();
    if (!tz.is_empty() && !loc.is_empty()) || proxy_type != "socks5" {
        return (tz, loc);
    }
    let host = proxy_host.trim();
    if host != "127.0.0.1" && host != "localhost" {
        return (tz, loc);
    }
    let Ok(port) = proxy_port.trim().parse::<u16>() else {
        return (tz, loc);
    };
    if let Some(slot) = status.slots.iter().find(|s| s.port == port) {
        if let Some((auto_tz, auto_loc)) = timezone_for_colo(&slot.colo) {
            if tz.is_empty() {
                tz = auto_tz.to_string();
            }
            if loc.is_empty() {
                loc = auto_loc.to_string();
            }
        }
    }
    (tz, loc)
}

/// Fail-closed check untuk profil yang memakai port lokal LightWarp (127.0.0.1:40001..40100).
pub fn verify_profile_tunnel(proxy_type: &str, proxy_host: &str, proxy_port: &str, status: &WarpStatus) -> Result<(), String> {
    if proxy_type != "socks5" {
        return Ok(());
    }
    let host = proxy_host.trim();
    if host != "127.0.0.1" && host != "localhost" {
        return Ok(());
    }
    let Ok(port) = proxy_port.trim().parse::<u16>() else {
        return Ok(());
    };
    if !(40001..=40100).contains(&port) {
        return Ok(());
    }

    if !status.running {
        return Err("WARP belum aktif. Nyalakan WARP dulu sebelum membuka akun ini.".to_string());
    }
    let Some(slot) = status.slots.iter().find(|s| s.port == port) else {
        return Err(format!(
            "Tunnel port {} belum siap di LightWarp (tunggu indikator WARP hijau).",
            port
        ));
    };
    if !slot.healthy {
        return Err(format!("Tunnel port {} sedang tidak sehat (fail-closed).", port));
    }
    if slot.duplicate {
        return Err(format!(
            "IP tunnel port {} ({}) kembar dengan akun lain (fail-closed).",
            port, slot.exit_ip
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prof(port: &str) -> profile::Profile {
        profile::Profile {
            id: format!("p{}", port),
            name: format!("Akun {}", port),
            proxy_type: "socks5".into(),
            proxy_host: "127.0.0.1".into(),
            proxy_port: port.into(),
            proxy_user: String::new(),
            proxy_pass: String::new(),
            user_agent: String::new(),
            start_url: String::new(),
            timezone: String::new(),
            locale: String::new(),
            daily_limit: 50,
            daily_like_limit: 100,
        }
    }

    fn slot(port: u16, healthy: bool) -> TunnelSlotInfo {
        TunnelSlotInfo {
            index: 0,
            port,
            healthy,
            exit_ip: "104.28.0.1".into(),
            colo: "SIN".into(),
            latency_ms: 30,
            duplicate: false,
        }
    }

    #[test]
    fn auto_proxy_picks_next_unused_port() {
        // Dua akun sudah memakai 40001 & 40002 → akun ke-3 dapat 40003.
        let profiles = vec![prof("40001"), prof("40002")];
        let mut st = WarpStatus::default();
        assert_eq!(next_free_port(&profiles, &st), Some(40003));

        st.running = true;
        st.slots = vec![slot(40001, true), slot(40002, true)];
        assert_eq!(next_free_port(&profiles, &st), Some(40003));

        // Slot 40003 sudah disediakan LightWarp → tetap dipilih.
        st.slots.push(slot(40003, true));
        assert_eq!(next_free_port(&profiles, &st), Some(40003));

        // Kalau akun ke-3 sudah ada (40003 dipakai), berikutnya 40004.
        let profiles3 = vec![prof("40001"), prof("40002"), prof("40003")];
        assert_eq!(next_free_port(&profiles3, &st), Some(40004));
    }

    #[test]
    fn auto_proxy_skips_non_lightwarp_proxies() {
        // Proxy http eksternal tidak dihitung sebagai pemakai port LightWarp.
        let mut p = prof("40001");
        p.proxy_type = "http".into();
        let p2 = prof("40002");
        let st = WarpStatus::default();
        assert_eq!(next_free_port(&[p, p2], &st), Some(40001));
    }

    #[test]
    fn decodes_chunked_body() {
        // Body >2KB dari Go net/http datang sebagai chunked; tanpa decode JSON gagal.
        let raw = b"5\r\n{\"a\":\r\n4\r\n123}\r\n0\r\n\r\n";
        assert_eq!(String::from_utf8(decode_chunked(raw)).unwrap(), "{\"a\":123}");
    }

    #[test]
    fn resolves_tz_and_locale_from_warp_colo() {
        let mut st = WarpStatus::default();
        st.running = true;
        st.slots.push(slot(40001, true));
        let (tz, loc) = resolve_warp_tz_locale("socks5", "127.0.0.1", "40001", "", "", &st);
        assert_eq!(tz, "Asia/Singapore");
        assert_eq!(loc, "en-SG");

        // Explicit setting takes priority over WARP colo
        let (tz2, loc2) = resolve_warp_tz_locale(
            "socks5",
            "127.0.0.1",
            "40001",
            "Asia/Jakarta",
            "id-ID",
            &st,
        );
        assert_eq!(tz2, "Asia/Jakarta");
        assert_eq!(loc2, "id-ID");
    }
}

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub proxy_type: String, // "none" | "http" | "socks5"
    pub proxy_host: String,
    pub proxy_port: String,
    pub proxy_user: String,
    pub proxy_pass: String,
    pub user_agent: String,
    pub start_url: String,
    #[serde(default)]
    pub timezone: String,
    #[serde(default)]
    pub locale: String,
    #[serde(default = "default_daily_limit")]
    pub daily_limit: u32,
    #[serde(default = "default_daily_like_limit")]
    pub daily_like_limit: u32,
}

pub fn default_daily_limit() -> u32 {
    100
}

pub fn default_daily_like_limit() -> u32 {
    100
}

impl Profile {
    pub fn session_dir(&self) -> PathBuf {
        let dir = data_root().join("sessions").join(&self.id);
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[allow(dead_code)]
    pub fn proxy_label(&self) -> String {
        if self.proxy_type == "none" || self.proxy_host.trim().is_empty() {
            "Direct (IP Asli)".to_string()
        } else {
            format!(
                "{}://{}:{}",
                self.proxy_type.to_uppercase(),
                self.proxy_host,
                self.proxy_port
            )
        }
    }
}

/// Folder data selalu sama, tidak tergantung working directory saat aplikasi dijalankan.
/// - Debug build (`cargo run`): tetap di `<root project>/data`
/// - Release build: di `<folder exe>/data` supaya portabel
/// - Bisa dioverride lewat env `MULTIPR_DATA_DIR`
pub fn data_root() -> PathBuf {
    let dir = if let Ok(custom) = std::env::var("MULTIPR_DATA_DIR") {
        PathBuf::from(custom)
    } else if cfg!(debug_assertions) {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data")
    } else {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
            .join("data")
    };
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn profiles_path() -> PathBuf {
    data_root().join("profiles.json")
}

pub fn load_profiles() -> Vec<Profile> {
    let path = profiles_path();
    if !path.exists() {
        let defaults = vec![
            Profile {
                id: "akun_1".to_string(),
                name: "Akun IG 1".to_string(),
                proxy_type: "none".to_string(),
                proxy_host: String::new(),
                proxy_port: String::new(),
                proxy_user: String::new(),
                proxy_pass: String::new(),
                user_agent: default_user_agent(0),
                start_url: "https://pr.social/login".to_string(),
                timezone: String::new(),
                locale: String::new(),
                daily_limit: 100,
                daily_like_limit: 100,
            },
            Profile {
                id: "akun_2".to_string(),
                name: "Akun IG 2".to_string(),
                proxy_type: "none".to_string(),
                proxy_host: String::new(),
                proxy_port: String::new(),
                proxy_user: String::new(),
                proxy_pass: String::new(),
                user_agent: default_user_agent(1),
                start_url: "https://pr.social/login".to_string(),
                timezone: String::new(),
                locale: String::new(),
                daily_limit: 100,
                daily_like_limit: 100,
            },
        ];
        save_profiles(&defaults);
        return defaults;
    }

    let raw = fs::read_to_string(&path).unwrap_or_default();
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_profiles(profiles: &[Profile]) {
    if let Ok(json) = serde_json::to_string_pretty(profiles) {
        let _ = fs::write(profiles_path(), json);
    }
}

pub fn default_user_agent(index: usize) -> String {
    let agents = [
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36",
        "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.6778.135 Mobile Safari/537.36",
        "Mozilla/5.0 (iPhone; CPU iPhone OS 17_6 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.6 Mobile/15E148 Safari/604.1",
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
    ];
    agents[index % agents.len()].to_string()
}

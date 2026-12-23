mod antidetect;
mod lightwarp;
mod profile;
mod proxy_bridge;

use lightwarp::{LightWarpManager, WarpStatus};
use profile::{default_user_agent, load_profiles, save_profiles, Profile};
use proxy_bridge::ProxyBridge;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
    window::WindowBuilder,
};
use webview2_com::CallDevToolsProtocolMethodCompletedHandler;
use windows_core::HSTRING;
use wry::{
    dpi::{LogicalPosition as WryPos, LogicalSize as WrySize},
    PageLoadEvent, ProxyConfig, ProxyEndpoint, Rect, WebContext, WebView, WebViewBuilder,
    WebViewBuilderExtWindows, WebViewExtWindows,
};

const SIDEBAR_WIDTH: f64 = 270.0;
const MAX_ACTIVE_WINDOWS: usize = 5;

#[derive(Debug, Deserialize)]
struct IpcMessage {
    action: String,
    id: Option<String>,
    layout: Option<String>,
    name: Option<String>,
    proxy_type: Option<String>,
    proxy_host: Option<String>,
    proxy_port: Option<String>,
    proxy_user: Option<String>,
    proxy_pass: Option<String>,
    ua_preset: Option<String>,
    start_url: Option<String>,
    url: Option<String>,
    target: Option<String>,
    ig_url: Option<String>,
    x: Option<f64>,
    y: Option<f64>,
    count: Option<u32>,
    platform: Option<String>,
    timezone: Option<String>,
    locale: Option<String>,
    auto_proxy: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct DailyCounts {
    date: String,
    ig: u32,
    #[serde(default)]
    x: u32,
}

#[derive(Debug)]
enum UserEvent {
    Ipc(IpcMessage),
    IgPageLoaded(String),
    WarpTick(WarpStatus),
}

#[derive(Serialize)]
struct UiState<'a> {
    profiles: &'a [Profile],
    #[serde(rename = "activeIds")]
    active_ids: Vec<String>,
    #[serde(rename = "farmingIds")]
    farming_ids: Vec<String>,
    #[serde(rename = "activeTabs")]
    active_tabs: HashMap<String, String>,
    #[serde(rename = "dailyCounts")]
    daily_counts: HashMap<String, (u32, u32)>,
    #[serde(rename = "layoutMode")]
    layout: &'a str,
    #[serde(rename = "focusedId")]
    focused_id: Option<&'a str>,
    warp: &'a WarpStatus,
    #[serde(rename = "lastError")]
    last_error: Option<&'a str>,
}

struct AccountInstance {
    context: WebContext,
    pr_webview: WebView,
    ig_webview: Option<WebView>,
    x_webview: Option<WebView>,
    active_tab: String, // "pr" | "ig" | "x"
    pending_ig_follow: bool,
    is_farming: bool,
    init_script: String,
    user_agent: String,
    timezone: String,
    locale: String,
    proxy_cfg: Option<ProxyConfig>,
    _proxy_bridge: Option<ProxyBridge>,
}

fn main() -> wry::Result<()> {
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy: EventLoopProxy<UserEvent> = event_loop.create_proxy();

    let window = WindowBuilder::new()
        .with_title("multi-PR — Multi-Account Instagram Browser")
        .with_inner_size(LogicalSize::new(1380.0, 820.0))
        .build(&event_loop)
        .expect("Failed to create main window");

    let initial_size = window.inner_size().to_logical::<f64>(window.scale_factor());

    let sidebar_ipc = proxy.clone();
    let sidebar = WebViewBuilder::new()
        .with_html(include_str!("ui.html"))
        .with_bounds(Rect {
            position: WryPos::new(0.0, 0.0).into(),
            size: WrySize::new(SIDEBAR_WIDTH, initial_size.height).into(),
        })
        .with_ipc_handler(move |req| {
            if let Ok(msg) = serde_json::from_str::<IpcMessage>(req.body()) {
                let _ = sidebar_ipc.send_event(UserEvent::Ipc(msg));
            }
        })
        .build_as_child(&window)?;

    let mut profiles = load_profiles();
    let mut instances: HashMap<String, AccountInstance> = HashMap::new();
    let mut active_order: Vec<String> = Vec::new();
    let mut layout_mode = String::from("grid"); // "grid" | "tab"
    let mut focused_id: Option<String> = None;
    let mut lw_manager = LightWarpManager::new();
    let mut warp_status = lw_manager.status();
    let mut last_error: Option<String> = None;

    // Auto-start LightWarp sidecar jika binary tersedia dan ada profil yang pakai port 40001+
    let warp_profile_count = profiles
        .iter()
        .filter(|p| {
            p.proxy_type == "socks5"
                && (p.proxy_host.trim() == "127.0.0.1" || p.proxy_host.trim() == "localhost")
                && p.proxy_port
                    .trim()
                    .parse::<u16>()
                    .map(|pt| (40001..=40100).contains(&pt))
                    .unwrap_or(false)
        })
        .count();
    if LightWarpManager::is_available() && warp_profile_count > 0 {
        let _ = lw_manager.ensure_started(warp_profile_count.max(2));
        warp_status = lw_manager.status();
    }

    // Background poller ringan tiap 3 detik untuk update status & IP LightWarp ke UI
    let warp_proxy = proxy.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(3));
        let st = lightwarp::poll_api_status();
        let _ = warp_proxy.send_event(UserEvent::WarpTick(st));
    });

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                // Drop semua WebView dulu supaya WebView2 menutup dengan rapi
                // dan cookie/sesi tiap profil sempat tersimpan ke disk.
                instances.clear();
                active_order.clear();
                lw_manager.stop();
                *control_flow = ControlFlow::Exit;
            }
            Event::WindowEvent {
                event: WindowEvent::Resized(new_size),
                ..
            } => {
                let logical = new_size.to_logical::<f64>(window.scale_factor());
                let _ = sidebar.set_bounds(Rect {
                    position: WryPos::new(0.0, 0.0).into(),
                    size: WrySize::new(SIDEBAR_WIDTH, logical.height).into(),
                });
                relayout_webviews(
                    &window,
                    &instances,
                    &active_order,
                    &layout_mode,
                    focused_id.as_deref(),
                );
            }
            Event::UserEvent(UserEvent::Ipc(msg)) => {
                match msg.action.as_str() {
                    "init" => {
                        push_state(&sidebar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                    }
                    "warp_start" => {
                        let need = profiles.len().max(2);
                        match lw_manager.ensure_started(need) {
                            Ok(()) => last_error = None,
                            Err(e) => last_error = Some(e),
                        }
                        warp_status = lw_manager.status();
                        push_state(&sidebar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                    }
                    "warp_stop" => {
                        lw_manager.stop();
                        warp_status = lw_manager.status();
                        last_error = None;
                        push_state(&sidebar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                    }
                    "dismiss_error" => {
                        last_error = None;
                        push_state(&sidebar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                    }
                    "add_profile" => {
                        let id = format!(
                            "akun_{}",
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_millis())
                                .unwrap_or(0)
                        );
                        let ua = match msg.ua_preset.as_deref() {
                            Some("android") => default_user_agent(2),
                            Some("iphone") => default_user_agent(3),
                            Some("mac") => default_user_agent(4),
                            _ => default_user_agent(0),
                        };
                        // Auto-assign proxy LightWarp: pakai slot berikutnya yang belum terpakai.
                        let mut p_type = msg.proxy_type.clone().unwrap_or_else(|| "none".to_string());
                        let mut p_host = msg.proxy_host.clone().unwrap_or_default().trim().to_string();
                        let mut p_port = msg.proxy_port.clone().unwrap_or_default().trim().to_string();
                        if msg.auto_proxy.unwrap_or(false)
                            || p_type.is_empty()
                            || (p_type == "none" && p_host.is_empty() && p_port.is_empty())
                        {
                            warp_status = lw_manager.status();
                            if let Some(free_port) = lightwarp::next_free_port(&profiles, &warp_status) {
                                p_type = "socks5".to_string();
                                p_host = "127.0.0.1".to_string();
                                p_port = free_port.to_string();
                            }
                        }
                        let new_p = Profile {
                            id,
                            name: msg.name.unwrap_or_else(|| "Akun IG".to_string()),
                            proxy_type: p_type,
                            proxy_host: p_host,
                            proxy_port: p_port,
                            proxy_user: msg.proxy_user.unwrap_or_default(),
                            proxy_pass: msg.proxy_pass.unwrap_or_default(),
                            user_agent: ua,
                            start_url: msg
                                .start_url
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or_else(|| "https://pr.social/login".to_string()),
                            timezone: msg.timezone.unwrap_or_default().trim().to_string(),
                            locale: msg.locale.unwrap_or_default().trim().to_string(),
                            };
                        profiles.push(new_p);
                        save_profiles(&profiles);
                        // Pastikan jumlah tunnel LightWarp cukup untuk semua akun.
                        if lw_manager.status().running && profiles.len() > warp_status.count {
                            let need = profiles.len();
                            if lw_manager.ensure_started(need).is_ok() {
                                warp_status = lw_manager.status();
                            }
                        }
                        push_state(&sidebar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                    }
                    "edit_profile" => {
                        if let Some(id) = msg.id {
                            let was_open = instances.contains_key(&id);
                            if let Some(prof) = profiles.iter_mut().find(|p| p.id == id) {
                                if let Some(name) = msg.name.filter(|s| !s.trim().is_empty()) {
                                    prof.name = name.trim().to_string();
                                }
                                if let Some(url) = msg.start_url.filter(|s| !s.trim().is_empty()) {
                                    prof.start_url = url.trim().to_string();
                                }
                                if let Some(pt) = msg.proxy_type {
                                    prof.proxy_type = pt;
                                }
                                prof.proxy_host = msg.proxy_host.unwrap_or_default().trim().to_string();
                                prof.proxy_port = msg.proxy_port.unwrap_or_default().trim().to_string();
                                prof.proxy_user = msg.proxy_user.unwrap_or_default().trim().to_string();
                                prof.proxy_pass = msg.proxy_pass.unwrap_or_default();
                                prof.user_agent = match msg.ua_preset.as_deref() {
                                    Some("android") => default_user_agent(2),
                                    Some("iphone") => default_user_agent(3),
                                    Some("mac") => default_user_agent(4),
                                    _ => default_user_agent(0),
                                };
                                prof.timezone = msg.timezone.unwrap_or_default().trim().to_string();
                                prof.locale = msg.locale.unwrap_or_default().trim().to_string();
                                let updated_prof = prof.clone();
                                save_profiles(&profiles);

                                if was_open {
                                    instances.remove(&id);
                                    warp_status = lw_manager.status();
                                    if let Err(err_msg) = lightwarp::verify_profile_tunnel(
                                        &updated_prof.proxy_type,
                                        &updated_prof.proxy_host,
                                        &updated_prof.proxy_port,
                                        &warp_status,
                                    ) {
                                        last_error = Some(err_msg);
                                        active_order.retain(|x| x != &id);
                                        if focused_id.as_deref() == Some(id.as_str()) {
                                            focused_id = active_order.last().cloned();
                                        }
                                        relayout_webviews(&window, &instances, &active_order, &layout_mode, focused_id.as_deref());
                                    } else if let Ok(inst) = spawn_account_webview(&window, &updated_prof, &proxy, &warp_status) {
                                        last_error = None;
                                        instances.insert(id.clone(), inst);
                                        relayout_webviews(
                                            &window,
                                            &instances,
                                            &active_order,
                                            &layout_mode,
                                            focused_id.as_deref(),
                                        );
                                    } else {
                                        active_order.retain(|x| x != &id);
                                        if focused_id.as_deref() == Some(id.as_str()) {
                                            focused_id = active_order.last().cloned();
                                        }
                                    }
                                }

                                push_state(&sidebar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                            }
                        }
                    }
                    "delete_profile" => {
                        if let Some(id) = msg.id {
                            if !instances.contains_key(&id) {
                                profiles.retain(|p| p.id != id);
                                save_profiles(&profiles);
                                push_state(&sidebar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                            }
                        }
                    }
                    "open_profile" => {
                        if let Some(id) = msg.id {
                            if !instances.contains_key(&id) && active_order.len() < MAX_ACTIVE_WINDOWS {
                                if let Some(prof) = profiles.iter().find(|p| p.id == id) {
                                    warp_status = lw_manager.status();
                                    if let Err(err_msg) = lightwarp::verify_profile_tunnel(
                                        &prof.proxy_type,
                                        &prof.proxy_host,
                                        &prof.proxy_port,
                                        &warp_status,
                                    ) {
                                        last_error = Some(err_msg);
                                        push_state(&sidebar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                                    } else if let Ok(inst) = spawn_account_webview(&window, prof, &proxy, &warp_status) {
                                        last_error = None;
                                        instances.insert(id.clone(), inst);
                                        active_order.push(id.clone());
                                        focused_id = Some(id);
                                        relayout_webviews(
                                            &window,
                                            &instances,
                                            &active_order,
                                            &layout_mode,
                                            focused_id.as_deref(),
                                        );
                                        push_state(&sidebar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                                    }
                                }
                            }
                        }
                    }
                    "close_profile" => {
                        if let Some(id) = msg.id {
                            instances.remove(&id);
                            active_order.retain(|x| x != &id);
                            if focused_id.as_deref() == Some(id.as_str()) {
                                focused_id = active_order.last().cloned();
                            }
                            relayout_webviews(
                                &window,
                                &instances,
                                &active_order,
                                &layout_mode,
                                focused_id.as_deref(),
                            );
                            push_state(&sidebar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                        }
                    }
                    "focus_profile" => {
                        if let Some(id) = msg.id {
                            if instances.contains_key(&id) {
                                focused_id = Some(id);
                                if layout_mode == "tab" {
                                    relayout_webviews(
                                        &window,
                                        &instances,
                                        &active_order,
                                        &layout_mode,
                                        focused_id.as_deref(),
                                    );
                                }
                                push_state(&sidebar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                            }
                        }
                    }
                    "set_layout" => {
                        if let Some(mode) = msg.layout {
                            layout_mode = mode;
                            relayout_webviews(
                                &window,
                                &instances,
                                &active_order,
                                &layout_mode,
                                focused_id.as_deref(),
                            );
                            push_state(&sidebar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                        }
                    }
                    "open_pr" => {
                        if let Some(id) = msg.id {
                            if let Some(inst) = instances.get_mut(&id) {
                                inst.active_tab = "pr".to_string();
                                relayout_webviews(
                                    &window,
                                    &instances,
                                    &active_order,
                                    &layout_mode,
                                    focused_id.as_deref(),
                                );
                                push_state(&sidebar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                            }
                        }
                    }
                    "open_ig" => {
                        if let Some(id) = msg.id {
                            if let Some(inst) = instances.get_mut(&id) {
                                if inst.ig_webview.is_none() {
                                    if let Ok(ig_wv) = spawn_child_webview(
                                        &window,
                                        &mut inst.context,
                                        "https://www.instagram.com/",
                                        &inst.user_agent,
                                        &inst.init_script,
                                        &inst.timezone,
                                        &inst.locale,
                                        inst.proxy_cfg.clone(),
                                        Some(proxy.clone()),
                                        Some((id.clone(), proxy.clone())),
                                    ) {
                                        inst.ig_webview = Some(ig_wv);
                                    }
                                }
                                inst.active_tab = "ig".to_string();
                                relayout_webviews(
                                    &window,
                                    &instances,
                                    &active_order,
                                    &layout_mode,
                                    focused_id.as_deref(),
                                );
                                push_state(&sidebar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                            }
                        }
                    }
                    "open_x" => {
                        if let Some(id) = msg.id {
                            if let Some(inst) = instances.get_mut(&id) {
                                if inst.x_webview.is_none() {
                                    if let Ok(x_wv) = spawn_child_webview(
                                        &window,
                                        &mut inst.context,
                                        "https://x.com/",
                                        &inst.user_agent,
                                        &inst.init_script,
                                        &inst.timezone,
                                        &inst.locale,
                                        inst.proxy_cfg.clone(),
                                        Some(proxy.clone()),
                                        None,
                                    ) {
                                        inst.x_webview = Some(x_wv);
                                    }
                                }
                                inst.active_tab = "x".to_string();
                                relayout_webviews(
                                    &window,
                                    &instances,
                                    &active_order,
                                    &layout_mode,
                                    focused_id.as_deref(),
                                );
                                push_state(&sidebar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                            }
                        }
                    }
                    "pr_follow_ig" => {
                        if let (Some(id), Some(ig_url)) = (msg.id, msg.ig_url) {
                            if let Some(inst) = instances.get_mut(&id) {
                                inst.pending_ig_follow = true;
                                inst.active_tab = "ig".to_string();
                                if let Some(ig_wv) = &inst.ig_webview {
                                    let _ = ig_wv.load_url(&ig_url);
                                } else if let Ok(ig_wv) = spawn_child_webview(
                                    &window,
                                    &mut inst.context,
                                    &ig_url,
                                    &inst.user_agent,
                                    &inst.init_script,
                                    &inst.timezone,
                                    &inst.locale,
                                    inst.proxy_cfg.clone(),
                                    Some(proxy.clone()),
                                    Some((id.clone(), proxy.clone())),
                                ) {
                                    inst.ig_webview = Some(ig_wv);
                                }
                            }
                            relayout_webviews(
                                &window,
                                &instances,
                                &active_order,
                                &layout_mode,
                                focused_id.as_deref(),
                            );
                        }
                    }
                    "ig_follow_confirmed" => {
                        if let Some(id) = msg.id {
                            if let Some(inst) = instances.get_mut(&id) {
                                inst.active_tab = "pr".to_string();
                                inst.ig_webview = None;
                                let _ = inst.pr_webview.evaluate_script(
                                    "window.__multiprCheckMyFollow && window.__multiprCheckMyFollow();",
                                );
                            }
                            relayout_webviews(
                                &window,
                                &instances,
                                &active_order,
                                &layout_mode,
                                focused_id.as_deref(),
                            );
                        }
                    }
                    "cdp_click" => {
                        if let (Some(id), Some(x), Some(y)) = (msg.id, msg.x, msg.y) {
                            if let Some(inst) = instances.get(&id) {
                                let wv = if msg.target.as_deref() == Some("ig") {
                                    inst.ig_webview.as_ref().unwrap_or(&inst.pr_webview)
                                } else {
                                    &inst.pr_webview
                                };
                                dispatch_cdp_click(wv, x, y);
                            }
                        }
                    }
                    "gas_farm" => {
                        if let Some(id) = msg.id {
                            let (ig_c, tt_c) = {
                                let path = profile::data_root().join("daily_follows.json");
                                let today = format!(
                                    "{}",
                                    std::time::SystemTime::now()
                                        .duration_since(std::time::UNIX_EPOCH)
                                        .map(|d| d.as_secs() / 86400)
                                        .unwrap_or(0)
                                );
                                std::fs::read_to_string(&path)
                                    .ok()
                                    .and_then(|s| serde_json::from_str::<HashMap<String, DailyCounts>>(&s).ok())
                                    .and_then(|m| m.get(&id).cloned())
                                    .filter(|dc| dc.date == today)
                                    .map(|dc| (dc.ig, dc.x))
                                    .unwrap_or((0, 0))
                                    };
                                    if let Some(inst) = instances.get_mut(&id) {
                                    let target_plat = msg.platform.clone().unwrap_or_else(|| "ig".to_string());
                                    inst.active_tab = "pr".to_string();
                                    inst.is_farming = true;
                                    let script = format!(
                                    r#"
                                        (function() {{
                                            window.__multiprDailyCounts = {{ ig: {}, x: {} }};
                                            window.__multiprTargetPlatform = '{}';
                                        if (window.location.pathname.includes('/tasks')) {{
                                            window.__multiprGasFarm && window.__multiprGasFarm();
                                        }} else {{
                                            sessionStorage.setItem('multipr_gas_farm', '1');
                                            window.location.href = 'https://pr.social/tasks';
                                        }}
                                    }})();
                                "#,
                                    ig_c, tt_c, target_plat
                                );
                                let _ = inst.pr_webview.evaluate_script(&script);
                            }
                            push_state(&sidebar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                            relayout_webviews(
                                &window,
                                &instances,
                                &active_order,
                                &layout_mode,
                                focused_id.as_deref(),
                            );
                        }
                    }
                    "stop_farm" => {
                        if let Some(id) = msg.id {
                            if let Some(inst) = instances.get_mut(&id) {
                                inst.is_farming = false;
                                let _ = inst.pr_webview.evaluate_script(
                                    "window.__multiprStopFarm && window.__multiprStopFarm();",
                                );
                            }
                            push_state(&sidebar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                        }
                    }
                    "farming_stopped" => {
                        if let Some(id) = msg.id {
                            if let Some(inst) = instances.get_mut(&id) {
                                inst.is_farming = false;
                            }
                            push_state(&sidebar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                        }
                    }
                    "sync_daily_count" => {
                        if let (Some(id), Some(c)) = (msg.id, msg.count) {
                            let path = profile::data_root().join("daily_follows.json");
                            let today = format!(
                                "{}",
                                std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map(|d| d.as_secs() / 86400)
                                    .unwrap_or(0)
                            );
                            let mut map: HashMap<String, DailyCounts> = std::fs::read_to_string(&path)
                                .ok()
                                .and_then(|s| serde_json::from_str(&s).ok())
                                .unwrap_or_default();
                            let entry = map.entry(id).or_default();
                            if entry.date != today {
                                entry.date = today;
                                entry.ig = 0;
                                entry.x = 0;
                            }
                            match msg.platform.as_deref() {
                                Some("x") => entry.x = c,
                                _ => entry.ig = c,
                            }
                            if let Ok(json) = serde_json::to_string_pretty(&map) {
                                let _ = std::fs::write(&path, json);
                            }
                            push_state(&sidebar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                        }
                    }
                    "check_ip" => {
                        if let Some(id) = msg.id {
                            if let Some(inst) = instances.get(&id) {
                                let wv = active_webview_ref(inst);
                                let _ = wv.load_url("https://api.ipify.org?format=json");
                            }
                        }
                    }
                    "rotate_ip" => {
                        if let Some(id) = msg.id {
                            if let Some(port) = profiles
                                .iter()
                                .find(|p| p.id == id)
                                .and_then(|p| p.proxy_port.trim().parse::<u16>().ok())
                            {
                                if let Err(e) = lw_manager.rotate_port(port) {
                                    last_error = Some(e);
                                }
                            }
                            warp_status = lw_manager.status();
                            push_state(&sidebar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                        }
                    }
                    "refresh_tab" => {
                        if let Some(id) = msg.id {
                            if let Some(inst) = instances.get(&id) {
                                let wv = active_webview_ref(inst);
                                let _ = wv.evaluate_script("window.location.reload();");
                            }
                        }
                    }
                    "navigate_url" => {
                        if let Some(raw_url) = msg.url {
                            let target_id = msg.id.as_deref().or(focused_id.as_deref());
                            if let Some(tid) = target_id {
                                if let Some(inst) = instances.get(tid) {
                                    let trimmed = raw_url.trim();
                                    let full_url = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                                        trimmed.to_string()
                                    } else {
                                        format!("https://{}", trimmed)
                                    };
                                    let wv = active_webview_ref(inst);
                                    let _ = wv.load_url(&full_url);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            Event::UserEvent(UserEvent::IgPageLoaded(id)) => {
                if let Some(inst) = instances.get_mut(&id) {
                    if inst.pending_ig_follow {
                        inst.pending_ig_follow = false;
                        if let Some(ig_wv) = &inst.ig_webview {
                            let _ = ig_wv.evaluate_script(
                                "window.__multiprFollowIg && window.__multiprFollowIg();",
                            );
                        }
                    }
                }
            }
            Event::UserEvent(UserEvent::WarpTick(_st)) => {
                warp_status = lw_manager.status();
                // Auto-heal IP kembar: rotasi tunnel yang kembar & belum dipakai akun aktif.
                let busy_ports: Vec<u16> = active_order
                    .iter()
                    .filter_map(|id| profiles.iter().find(|p| &p.id == id))
                    .filter_map(|p| p.proxy_port.trim().parse::<u16>().ok())
                    .collect();
                let _ = lw_manager.heal_duplicates(&warp_status, &busy_ports);
                let mut closed_reasons = Vec::new();
                for id in active_order.clone() {
                    if let Some(prof) = profiles.iter().find(|p| p.id == id) {
                        if let Err(reason) = lightwarp::verify_profile_tunnel(
                            &prof.proxy_type,
                            &prof.proxy_host,
                            &prof.proxy_port,
                            &warp_status,
                        ) {
                            instances.remove(&id);
                            active_order.retain(|x| x != &id);
                            closed_reasons.push(format!("{}: {}", prof.name, reason));
                        }
                    }
                }
                if !closed_reasons.is_empty() {
                    if focused_id.as_deref().map(|fid| !instances.contains_key(fid)).unwrap_or(false) {
                        focused_id = active_order.last().cloned();
                    }
                    relayout_webviews(
                        &window,
                        &instances,
                        &active_order,
                        &layout_mode,
                        focused_id.as_deref(),
                    );
                    last_error = Some(closed_reasons.join(" | "));
                }
                push_state(&sidebar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
            }
            _ => {}
        }
    });
}

fn active_webview_ref(inst: &AccountInstance) -> &WebView {
    if inst.active_tab == "ig" {
        inst.ig_webview.as_ref().unwrap_or(&inst.pr_webview)
    } else if inst.active_tab == "x" {
        inst.x_webview.as_ref().unwrap_or(&inst.pr_webview)
    } else {
        &inst.pr_webview
    }
}

fn dispatch_cdp_click(webview: &WebView, x: f64, y: f64) {
    let core = webview.webview();
    let events = [
        serde_json::json!({
            "type": "mouseMoved",
            "x": x,
            "y": y
        }),
        serde_json::json!({
            "type": "mousePressed",
            "x": x,
            "y": y,
            "button": "left",
            "clickCount": 1
        }),
        serde_json::json!({
            "type": "mouseReleased",
            "x": x,
            "y": y,
            "button": "left",
            "clickCount": 1
        }),
    ];

    let method = HSTRING::from("Input.dispatchMouseEvent");
    for ev in events {
        let params = HSTRING::from(ev.to_string());
        let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
        unsafe {
            let _ = core.CallDevToolsProtocolMethod(&method, &params, &handler);
        }
    }
}

fn apply_cdp_emulation(webview: &WebView, timezone: &str, locale: &str) {
    let core = webview.webview();
    let tz = timezone.trim();
    if !tz.is_empty() {
        let method = HSTRING::from("Emulation.setTimezoneOverride");
        let params = HSTRING::from(serde_json::json!({ "timezoneId": tz }).to_string());
        let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
        unsafe {
            let _ = core.CallDevToolsProtocolMethod(&method, &params, &handler);
        }
    }
    let loc = locale.trim();
    if !loc.is_empty() {
        let method = HSTRING::from("Emulation.setLocaleOverride");
        let params = HSTRING::from(serde_json::json!({ "locale": loc }).to_string());
        let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
        unsafe {
            let _ = core.CallDevToolsProtocolMethod(&method, &params, &handler);
        }
    }
}

fn spawn_child_webview(
    window: &tao::window::Window,
    context: &mut WebContext,
    url: &str,
    user_agent: &str,
    init_script: &str,
    timezone: &str,
    locale: &str,
    proxy_cfg: Option<ProxyConfig>,
    ipc_proxy: Option<EventLoopProxy<UserEvent>>,
    ig_page_load: Option<(String, EventLoopProxy<UserEvent>)>,
) -> wry::Result<WebView> {
    let mut builder = WebViewBuilder::new_with_web_context(context)
        .with_url(url)
        .with_user_agent(user_agent)
        .with_initialization_script(init_script)
        .with_new_window_req_handler(|_url, _features| wry::NewWindowResponse::Allow)
        .with_bounds(Rect {
            position: WryPos::new(SIDEBAR_WIDTH, 0.0).into(),
            size: WrySize::new(400.0, 600.0).into(),
        });

    let mut browser_args = String::from(
        "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection \
         --force-webrtc-ip-handling-policy=disable_non_proxied_udp \
         --enforce-webrtc-ip-permission-check",
    );
    if !locale.trim().is_empty() {
        browser_args.push_str(&format!(" --lang={}", locale.trim()));
    }
    if let Some(ref cfg) = proxy_cfg {
        match cfg {
            ProxyConfig::Http(ep) => {
                browser_args.push_str(&format!(" --proxy-server=http://{}:{}", ep.host, ep.port));
            }
            ProxyConfig::Socks5(ep) => {
                browser_args.push_str(&format!(" --proxy-server=socks5://{}:{}", ep.host, ep.port));
            }
        }
    }
    builder = builder.with_additional_browser_args(browser_args);

    if let Some(cfg) = proxy_cfg {
        builder = builder.with_proxy_config(cfg);
    }

    if let Some(proxy) = ipc_proxy {
        builder = builder.with_ipc_handler(move |req| {
            if let Ok(msg) = serde_json::from_str::<IpcMessage>(req.body()) {
                match msg.action.as_str() {
                    "pr_follow_ig" | "ig_follow_confirmed" | "cdp_click" | "farming_stopped"
                    | "sync_daily_count" => {
                        let _ = proxy.send_event(UserEvent::Ipc(msg));
                    }
                    _ => {}
                }
            }
        });
    }

    if let Some((prof_id, proxy)) = ig_page_load {
        builder = builder.with_on_page_load_handler(move |event, url| {
            if matches!(event, PageLoadEvent::Finished) && url.contains("instagram.com") {
                let _ = proxy.send_event(UserEvent::IgPageLoaded(prof_id.clone()));
            }
        });
    }

    let wv = builder.build_as_child(window)?;
    apply_cdp_emulation(&wv, timezone, locale);
    Ok(wv)
}

fn spawn_account_webview(
    window: &tao::window::Window,
    prof: &Profile,
    ipc_proxy: &EventLoopProxy<UserEvent>,
    warp_status: &WarpStatus,
) -> wry::Result<AccountInstance> {
    let (resolved_tz, resolved_locale) = lightwarp::resolve_warp_tz_locale(
        &prof.proxy_type,
        &prof.proxy_host,
        &prof.proxy_port,
        &prof.timezone,
        &prof.locale,
        warp_status,
    );
    let mut context = WebContext::new(Some(prof.session_dir()));
    let init_script = antidetect::build_init_script(&prof.id, &resolved_locale, &prof.user_agent);

    let mut proxy_bridge: Option<ProxyBridge> = None;
    let mut proxy_cfg: Option<ProxyConfig> = None;

    let has_host = !prof.proxy_host.trim().is_empty() && !prof.proxy_port.trim().is_empty();
    if has_host {
        match prof.proxy_type.as_str() {
            "http" => {
                if !prof.proxy_user.is_empty() {
                    if let Ok(bridge) = ProxyBridge::start(
                        prof.proxy_host.clone(),
                        prof.proxy_port.clone(),
                        prof.proxy_user.clone(),
                        prof.proxy_pass.clone(),
                    ) {
                        proxy_cfg = Some(ProxyConfig::Http(ProxyEndpoint {
                            host: "127.0.0.1".to_string(),
                            port: bridge.local_port.to_string(),
                        }));
                        proxy_bridge = Some(bridge);
                    }
                } else {
                    proxy_cfg = Some(ProxyConfig::Http(ProxyEndpoint {
                        host: prof.proxy_host.clone(),
                        port: prof.proxy_port.clone(),
                    }));
                }
            }
            "socks5" => {
                proxy_cfg = Some(ProxyConfig::Socks5(ProxyEndpoint {
                    host: prof.proxy_host.clone(),
                    port: prof.proxy_port.clone(),
                }));
            }
            _ => {}
        }
    }

    let pr_webview = spawn_child_webview(
        window,
        &mut context,
        &prof.start_url,
        &prof.user_agent,
        &init_script,
        &resolved_tz,
        &resolved_locale,
        proxy_cfg.clone(),
        Some(ipc_proxy.clone()),
        None,
    )?;

    Ok(AccountInstance {
        context,
        pr_webview,
        ig_webview: None,
        x_webview: None,
        active_tab: "pr".to_string(),
        pending_ig_follow: false,
        is_farming: false,
        init_script,
        user_agent: prof.user_agent.clone(),
        timezone: resolved_tz,
        locale: resolved_locale,
        proxy_cfg,
        _proxy_bridge: proxy_bridge,
    })
}

fn apply_instance_bounds(inst: &AccountInstance, visible: bool, rect: Rect) {
    if !visible {
        let _ = inst.pr_webview.set_visible(false);
        if let Some(ig) = &inst.ig_webview {
            let _ = ig.set_visible(false);
        }
        if let Some(x_wv) = &inst.x_webview {
            let _ = x_wv.set_visible(false);
        }
        return;
    }

    let show_ig = inst.active_tab == "ig" && inst.ig_webview.is_some();
    let show_x = inst.active_tab == "x" && inst.x_webview.is_some();
    let _ = inst.pr_webview.set_visible(!show_ig && !show_x);
    if !show_ig && !show_x {
        let _ = inst.pr_webview.set_bounds(rect);
    }
    if let Some(ig) = &inst.ig_webview {
        let _ = ig.set_visible(show_ig);
        if show_ig {
            let _ = ig.set_bounds(rect);
        }
    }
    if let Some(x_wv) = &inst.x_webview {
        let _ = x_wv.set_visible(show_x);
        if show_x {
            let _ = x_wv.set_bounds(rect);
        }
    }
}

fn relayout_webviews(
    window: &tao::window::Window,
    instances: &HashMap<String, AccountInstance>,
    active_order: &[String],
    layout_mode: &str,
    focused_id: Option<&str>,
) {
    if active_order.is_empty() {
        return;
    }

    let size = window.inner_size().to_logical::<f64>(window.scale_factor());
    let area_x = SIDEBAR_WIDTH;
    let area_w = (size.width - SIDEBAR_WIDTH).max(200.0);
    let area_h = size.height.max(200.0);

    if layout_mode == "tab" {
        let target_id = focused_id.or_else(|| active_order.last().map(|s| s.as_str()));
        for id in active_order {
            if let Some(inst) = instances.get(id) {
                let is_visible = Some(id.as_str()) == target_id;
                let rect = Rect {
                    position: WryPos::new(area_x, 0.0).into(),
                    size: WrySize::new(area_w, area_h).into(),
                };
                apply_instance_bounds(inst, is_visible, rect);
            }
        }
        return;
    }

    // Grid layout for 1..=5 windows
    let count = active_order.len();
    let cols = if count == 1 {
        1
    } else if count <= 4 {
        2
    } else {
        3
    };
    let rows = (count + cols - 1) / cols;
    let cell_w = area_w / (cols as f64);
    let cell_h = area_h / (rows as f64);

    for (idx, id) in active_order.iter().enumerate() {
        if let Some(inst) = instances.get(id) {
            let col = idx % cols;
            let row = idx / cols;
            let x = area_x + (col as f64) * cell_w;
            let y = (row as f64) * cell_h;
            let rect = Rect {
                position: WryPos::new(x, y).into(),
                size: WrySize::new(cell_w, cell_h).into(),
            };
            apply_instance_bounds(inst, true, rect);
        }
    }
}

fn push_state(
    sidebar: &WebView,
    profiles: &[Profile],
    active_order: &[String],
    instances: &HashMap<String, AccountInstance>,
    layout_mode: &str,
    focused_id: Option<&str>,
    warp: &WarpStatus,
    last_error: Option<&str>,
) {
    let farming_ids: Vec<String> = instances
        .iter()
        .filter(|(_, inst)| inst.is_farming)
        .map(|(id, _)| id.clone())
        .collect();
    let active_tabs: HashMap<String, String> = instances
        .iter()
        .map(|(id, inst)| (id.clone(), inst.active_tab.clone()))
        .collect();
    let daily_counts: HashMap<String, (u32, u32)> = {
        let path = profile::data_root().join("daily_follows.json");
        let today = format!(
            "{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() / 86400)
                .unwrap_or(0)
        );
        std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<HashMap<String, DailyCounts>>(&s).ok())
            .unwrap_or_default()
            .into_iter()
            .filter(|(_, dc)| dc.date == today)
            .map(|(id, dc)| (id, (dc.ig, dc.x)))
            .collect()
    };
    let state = UiState {
        profiles,
        active_ids: active_order.to_vec(),
        farming_ids,
        active_tabs,
        daily_counts,
        layout: layout_mode,
        focused_id,
        warp,
        last_error,
    };
    if let Ok(json) = serde_json::to_string(&state) {
        let js = format!("window.renderState && window.renderState({});", json);
        let _ = sidebar.evaluate_script(&js);
    }
}

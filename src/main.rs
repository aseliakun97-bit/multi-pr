mod antidetect;
mod lightwarp;
mod pr_api;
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
const CAROUSEL_BAR_HEIGHT: f64 = 46.0;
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
    reason: Option<String>,
    daily_limit: Option<u32>,
    daily_like_limit: Option<u32>,
    proxies_text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct DailyCounts {
    date: String,
    ig: u32,
    #[serde(default)]
    ig_like: u32,
    #[serde(default)]
    x: u32,
}

fn local_date_key() -> String {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTimeWin {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    unsafe extern "system" {
        fn GetLocalTime(lp_system_time: *mut SystemTimeWin);
    }
    let mut st = SystemTimeWin::default();
    unsafe {
        GetLocalTime(&mut st);
    }
    format!("{:04}-{:02}-{:02}", st.year, st.month, st.day)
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
    daily_counts: HashMap<String, (u32, u32, u32)>,
    #[serde(rename = "layoutMode")]
    layout: &'a str,
    #[serde(rename = "focusedId")]
    focused_id: Option<&'a str>,
    warp: &'a WarpStatus,
    #[serde(rename = "lastError")]
    last_error: Option<&'a str>,
    #[serde(rename = "stopReasons")]
    stop_reasons: HashMap<String, String>,
    #[serde(rename = "queueRunning")]
    queue_running: bool,
    #[serde(rename = "queueRemaining")]
    queue_remaining: usize,
}

struct AccountInstance {
    context: WebContext,
    pr_webview: WebView,
    ig_webview: Option<WebView>,
    x_webview: Option<WebView>,
    active_tab: String, // "pr" | "ig" | "x"
    pending_ig_follow: bool,
    pending_ig_like: bool,
    pending_ig_warmup: bool,
    is_farming: bool,
    stop_reason: Option<String>,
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

    let carousel_ipc = proxy.clone();
    let carousel_bar = WebViewBuilder::new()
        .with_html(include_str!("carousel.html"))
        .with_bounds(Rect {
            position: WryPos::new(SIDEBAR_WIDTH, 0.0).into(),
            size: WrySize::new(
                (initial_size.width - SIDEBAR_WIDTH).max(200.0),
                CAROUSEL_BAR_HEIGHT,
            )
            .into(),
        })
        .with_visible(false)
        .with_ipc_handler(move |req| {
            if let Ok(msg) = serde_json::from_str::<IpcMessage>(req.body()) {
                let _ = carousel_ipc.send_event(UserEvent::Ipc(msg));
            }
        })
        .build_as_child(&window)?;

    let mut profiles = load_profiles();
    let mut instances: HashMap<String, AccountInstance> = HashMap::new();
    let mut active_order: Vec<String> = Vec::new();
    let mut layout_mode = String::from("grid"); // "grid" | "tab" | "carousel" | "split2" | "split3" | "split4"
    let mut focused_id: Option<String> = None;
    let mut lw_manager = LightWarpManager::new();
    let mut warp_status = lw_manager.status();
    let mut last_error: Option<String> = None;
    let mut queue_running = false;
    let mut queue_pending: Vec<String> = Vec::new();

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
                let _ = carousel_bar.set_bounds(Rect {
                    position: WryPos::new(SIDEBAR_WIDTH, 0.0).into(),
                    size: WrySize::new(
                        (logical.width - SIDEBAR_WIDTH).max(200.0),
                        CAROUSEL_BAR_HEIGHT,
                    )
                    .into(),
                });
                relayout_webviews(
                    &window,
                    &carousel_bar,
                    &instances,
                    &active_order,
                    &layout_mode,
                    focused_id.as_deref(),
                );
            }
            Event::UserEvent(UserEvent::Ipc(msg)) => {
                match msg.action.as_str() {
                    "init" => {
                        push_state(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                    }
                    "warp_start" => {
                        let need = profiles.len().max(2);
                        match lw_manager.ensure_started(need) {
                            Ok(()) => last_error = None,
                            Err(e) => last_error = Some(e),
                        }
                        warp_status = lw_manager.status();
                        push_state(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                    }
                    "warp_stop" => {
                        lw_manager.stop();
                        warp_status = lw_manager.status();
                        last_error = None;
                        push_state(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                    }
                    "dismiss_error" => {
                        last_error = None;
                        push_state(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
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
                            name: msg.name.unwrap_or_else(|| format!("Bot {}", profiles.len() + 1)),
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
                            daily_limit: msg.daily_limit.unwrap_or(100).clamp(1, 500),
                            daily_like_limit: msg.daily_like_limit.unwrap_or(100).clamp(1, 500),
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
                        push_state(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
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
                                if let Some(dl) = msg.daily_limit {
                                    prof.daily_limit = dl.clamp(1, 500);
                                }
                                if let Some(dll) = msg.daily_like_limit {
                                    prof.daily_like_limit = dll.clamp(1, 500);
                                }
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
                                        relayout_webviews(&window, &carousel_bar, &instances, &active_order, &layout_mode, focused_id.as_deref());
                                    } else if let Ok(inst) = spawn_account_webview(&window, &updated_prof, &proxy, &warp_status) {
                                        last_error = None;
                                        instances.insert(id.clone(), inst);
                                        relayout_webviews(
                                            &window, &carousel_bar,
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

                                push_state(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                            }
                        }
                    }
                    "delete_profile" => {
                        if let Some(id) = msg.id {
                            if !instances.contains_key(&id) {
                                profiles.retain(|p| p.id != id);
                                save_profiles(&profiles);
                                push_state(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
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
                                        push_state(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                                    } else if let Ok(inst) = spawn_account_webview(&window, prof, &proxy, &warp_status) {
                                        last_error = None;
                                        instances.insert(id.clone(), inst);
                                        active_order.push(id.clone());
                                        focused_id = Some(id);
                                        relayout_webviews(
                                            &window, &carousel_bar,
                                            &instances,
                                            &active_order,
                                            &layout_mode,
                                            focused_id.as_deref(),
                                        );
                                        push_state(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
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
                                &window, &carousel_bar,
                                &instances,
                                &active_order,
                                &layout_mode,
                                focused_id.as_deref(),
                            );
                            push_state(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                        }
                    }
                    "focus_profile" => {
                        if let Some(id) = msg.id {
                            if instances.contains_key(&id) {
                                focused_id = Some(id);
                                if layout_mode == "tab" || layout_mode == "carousel" {
                                    relayout_webviews(
                                        &window,
                                        &carousel_bar,
                                        &instances,
                                        &active_order,
                                        &layout_mode,
                                        focused_id.as_deref(),
                                    );
                                }
                                push_state(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                            }
                        }
                    }
                    "set_layout" => {
                        if let Some(mode) = msg.layout {
                            layout_mode = mode;
                            relayout_webviews(
                                &window, &carousel_bar,
                                &instances,
                                &active_order,
                                &layout_mode,
                                focused_id.as_deref(),
                            );
                            push_state(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                        }
                    }
                    "open_pr" => {
                        if let Some(id) = msg.id {
                            if let Some(inst) = instances.get_mut(&id) {
                                inst.active_tab = "pr".to_string();
                                relayout_webviews(
                                    &window, &carousel_bar,
                                    &instances,
                                    &active_order,
                                    &layout_mode,
                                    focused_id.as_deref(),
                                );
                                push_state(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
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
                                    &window, &carousel_bar,
                                    &instances,
                                    &active_order,
                                    &layout_mode,
                                    focused_id.as_deref(),
                                );
                                push_state(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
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
                                    &window, &carousel_bar,
                                    &instances,
                                    &active_order,
                                    &layout_mode,
                                    focused_id.as_deref(),
                                );
                                push_state(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                            }
                        }
                    }
                    "pr_follow_ig" => {
                        if let (Some(id), Some(ig_url)) = (msg.id, msg.ig_url) {
                            if let Some(inst) = instances.get_mut(&id) {
                                if !inst.is_farming {
                                    return;
                                }
                                inst.pending_ig_follow = true;
                                inst.pending_ig_like = false;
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
                                &window, &carousel_bar,
                                &instances,
                                &active_order,
                                &layout_mode,
                                focused_id.as_deref(),
                            );
                        }
                    }
                    "pr_like_ig" => {
                        if let (Some(id), Some(ig_url)) = (msg.id, msg.ig_url) {
                            if let Some(inst) = instances.get_mut(&id) {
                                if !inst.is_farming {
                                    return;
                                }
                                inst.pending_ig_like = true;
                                inst.pending_ig_follow = false;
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
                                &window, &carousel_bar,
                                &instances,
                                &active_order,
                                &layout_mode,
                                focused_id.as_deref(),
                            );
                        }
                    }
                    "ig_follow_confirmed" | "ig_like_confirmed" => {
                        if let Some(id) = msg.id {
                            if let Some(inst) = instances.get_mut(&id) {
                                inst.active_tab = "pr".to_string();
                                inst.ig_webview = None;
                                if inst.is_farming {
                                    let _ = inst.pr_webview.evaluate_script(
                                        "window.__multiprCheckMyFollow && window.__multiprCheckMyFollow();",
                                    );
                                }
                            }
                            relayout_webviews(
                                &window, &carousel_bar,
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
                            let (ig_c, ig_like_c, tt_c) = {
                                let path = profile::data_root().join("daily_follows.json");
                                let today = local_date_key();
                                std::fs::read_to_string(&path)
                                    .ok()
                                    .and_then(|s| serde_json::from_str::<HashMap<String, DailyCounts>>(&s).ok())
                                    .and_then(|m| m.get(&id).cloned())
                                    .filter(|dc| dc.date == today)
                                    .map(|dc| (dc.ig, dc.ig_like, dc.x))
                                    .unwrap_or((0, 0, 0))
                                    };
                                    if let Some(inst) = instances.get_mut(&id) {
                                    let target_plat = msg.platform.clone().unwrap_or_else(|| "ig_follow".to_string());
                                    if target_plat == "x" {
                                        last_error = Some("Gas X belum tersedia. Gunakan Gas Follow atau Gas Like IG.".to_string());
                                        push_state(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                                    } else {
                                    inst.active_tab = "pr".to_string();
                                    inst.is_farming = true;
                                    inst.stop_reason = None;
                                    let (daily_lim, daily_like_lim) = profiles
                                        .iter()
                                        .find(|p| p.id == id)
                                        .map(|p| (p.daily_limit, p.daily_like_limit))
                                        .unwrap_or((100, 100));
                                    let script = format!(
                                    r#"
                                        (function() {{
                                            window.__multiprStopped = false;
                                            window.__multiprDailyLimit = {};
                                            window.__multiprDailyLikeLimit = {};
                                            window.__multiprDailyCounts = {{ ig: {}, ig_like: {}, x: {} }};
                                            window.__multiprTargetPlatform = '{}';
                                            try {{
                                                sessionStorage.setItem('multipr_daily_limit', '{}');
                                                sessionStorage.setItem('multipr_daily_like_limit', '{}');
                                                sessionStorage.setItem('multipr_daily_counts', JSON.stringify(window.__multiprDailyCounts));
                                                sessionStorage.setItem('multipr_target_platform', '{}');
                                            }} catch(e) {{}}
                                        if (window.location.pathname.includes('/tasks')) {{
                                            window.__multiprGasFarm && window.__multiprGasFarm();
                                        }} else {{
                                            sessionStorage.setItem('multipr_gas_farm', '1');
                                            window.location.href = 'https://pr.social/tasks';
                                        }}
                                    }})();
                                "#,
                                    daily_lim, daily_like_lim, ig_c, ig_like_c, tt_c, target_plat, daily_lim, daily_like_lim, target_plat
                                );
                                let _ = inst.pr_webview.evaluate_script(&script);
                                    push_state(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                                    relayout_webviews(
                                        &window, &carousel_bar,
                                        &instances,
                                        &active_order,
                                        &layout_mode,
                                        focused_id.as_deref(),
                                    );
                                    }
                            }
                        }
                    }
                    "stop_farm" => {
                        if let Some(id) = msg.id {
                            if let Some(inst) = instances.get_mut(&id) {
                                inst.is_farming = false;
                                inst.pending_ig_follow = false;
                                inst.pending_ig_like = false;
                                inst.pending_ig_warmup = false;
                                inst.stop_reason = Some("Dihentikan manual oleh user.".to_string());
                                let _ = inst.pr_webview.evaluate_script(
                                    "window.__multiprStopFarm && window.__multiprStopFarm();",
                                );
                                if let Some(ig_wv) = &inst.ig_webview {
                                    let _ = ig_wv.evaluate_script(
                                        "window.__multiprStopped = true; window.__multiprFollowing = false; window.__multiprLiking = false; window.__multiprWarmingUp = false;",
                                    );
                                }
                            }
                            push_state(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                        }
                    }
                    "farming_stopped" => {
                        if let Some(id) = msg.id {
                            let reason_text = msg.reason.clone().unwrap_or_else(|| "Farming berhenti.".to_string());
                            let prof_name = profiles
                                .iter()
                                .find(|p| p.id == id)
                                .map(|p| p.name.clone())
                                .unwrap_or_else(|| id.clone());
                            if let Some(inst) = instances.get_mut(&id) {
                                inst.is_farming = false;
                                inst.stop_reason = Some(reason_text.clone());
                                inst.active_tab = "pr".to_string();
                                inst.pending_ig_follow = false;
                                inst.pending_ig_like = false;
                                inst.pending_ig_warmup = false;
                                let _ = inst.pr_webview.evaluate_script(
                                    "window.__multiprFarming = false; window.__multiprStopped = true;",
                                );
                            }
                            last_error = Some(format!("[{}] {}", prof_name, reason_text));

                            // Jika Auto-Queue aktif dan slot farming selesai, tutup akun ini lalu antre akun berikutnya
                            if queue_running && !queue_pending.is_empty() {
                                instances.remove(&id);
                                active_order.retain(|x| x != &id);
                                if focused_id.as_deref() == Some(id.as_str()) {
                                    focused_id = active_order.last().cloned();
                                }
                                while active_order.len() < MAX_ACTIVE_WINDOWS && !queue_pending.is_empty() {
                                    let next_id = queue_pending.remove(0);
                                    if instances.contains_key(&next_id) {
                                        continue;
                                    }
                                    if let Some(prof) = profiles.iter().find(|p| p.id == next_id) {
                                        if lightwarp::verify_profile_tunnel(
                                            &prof.proxy_type,
                                            &prof.proxy_host,
                                            &prof.proxy_port,
                                            &warp_status,
                                        ).is_ok() {
                                            if let Ok(mut new_inst) = spawn_account_webview(&window, prof, &proxy, &warp_status) {
                                                new_inst.is_farming = true;
                                                let dl = prof.daily_limit;
                                                let _ = new_inst.pr_webview.evaluate_script(&format!(
                                                    "sessionStorage.setItem('multipr_daily_limit','{}');sessionStorage.setItem('multipr_target_platform','ig');sessionStorage.setItem('multipr_gas_farm','1');window.location.href='https://pr.social/tasks';",
                                                    dl
                                                ));
                                                instances.insert(next_id.clone(), new_inst);
                                                active_order.push(next_id.clone());
                                                focused_id = Some(next_id);
                                            }
                                        }
                                    }
                                }
                                if queue_pending.is_empty() && instances.values().all(|i| !i.is_farming) {
                                    queue_running = false;
                                }
                            }

                            relayout_webviews(
                                &window, &carousel_bar,
                                &instances,
                                &active_order,
                                &layout_mode,
                                focused_id.as_deref(),
                            );
                            push_state_full(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref(), queue_running, queue_pending.len());
                        }
                    }
                    "sync_daily_count" => {
                        if let (Some(id), Some(c)) = (msg.id, msg.count) {
                            let path = profile::data_root().join("daily_follows.json");
                            let today = local_date_key();
                            let mut map: HashMap<String, DailyCounts> = std::fs::read_to_string(&path)
                                .ok()
                                .and_then(|s| serde_json::from_str(&s).ok())
                                .unwrap_or_default();
                            let entry = map.entry(id).or_default();
                            if entry.date != today {
                                entry.date = today;
                                entry.ig = 0;
                                entry.ig_like = 0;
                                entry.x = 0;
                            }
                            match msg.platform.as_deref() {
                                Some("x") => entry.x = c,
                                Some("ig_like") => entry.ig_like = c,
                                _ => entry.ig = c,
                            }
                            if let Ok(json) = serde_json::to_string_pretty(&map) {
                                let _ = std::fs::write(&path, json);
                            }
                            push_state(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
                        }
                    }
                    "check_ip" => {
                        if let Some(id) = msg.id {
                            if let Some(prof) = profiles.iter().find(|p| p.id == id) {
                                // Tampilkan IP dari WARP status (sudah ada di memori)
                                let ip_text = if prof.proxy_type == "socks5" && prof.proxy_host == "127.0.0.1" {
                                    if let Some(port) = prof.proxy_port.trim().parse::<u16>().ok() {
                                        if let Some(slot) = warp_status.slots.iter().find(|s| s.port == port) {
                                            format!("{}", slot.exit_ip)
                                        } else {
                                            "Port tidak ditemukan di WARP".to_string()
                                        }
                                    } else {
                                        "Port tidak valid".to_string()
                                    }
                                } else if prof.proxy_type.is_empty() {
                                    "Direct (tidak pakai proxy)".to_string()
                                } else {
                                    format!("Proxy {}:{}", prof.proxy_host, prof.proxy_port)
                                };
                                
                                if let Some(inst) = instances.get(&id) {
                                    let wv = active_webview_ref(inst);
                                    let script = format!("alert('IP Akun Ini:\\n\\n{}\\n\\n(Klik OK untuk tutup)');", ip_text);
                                    let _ = wv.evaluate_script(&script);
                                }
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
                            push_state(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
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
                    "warmup_ig" => {
                        if let Some(id) = msg.id {
                            if let Some(inst) = instances.get_mut(&id) {
                                inst.pending_ig_warmup = true;
                                inst.active_tab = "ig".to_string();
                                inst.stop_reason = None;
                                if let Some(ig_wv) = &inst.ig_webview {
                                    let _ = ig_wv.load_url("https://www.instagram.com/");
                                } else if let Ok(ig_wv) = spawn_child_webview(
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
                                relayout_webviews(&window, &carousel_bar, &instances, &active_order, &layout_mode, focused_id.as_deref());
                                push_state_full(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref(), queue_running, queue_pending.len());
                            }
                        }
                    }
                    "gas_all" => {
                        queue_running = true;
                        queue_pending = profiles.iter().map(|p| p.id.clone()).collect();
                        // Mulai dari profil yang sudah terbuka dulu
                        for id in active_order.clone() {
                            queue_pending.retain(|x| x != &id);
                            if let Some(inst) = instances.get_mut(&id) {
                                if !inst.is_farming {
                                    inst.is_farming = true;
                                    inst.active_tab = "pr".to_string();
                                    inst.stop_reason = None;
                                    let dl = profiles.iter().find(|p| p.id == id).map(|p| p.daily_limit).unwrap_or(100);
                                    let _ = inst.pr_webview.evaluate_script(&format!(
                                        "window.__multiprStopped=false;window.__multiprDailyLimit={};sessionStorage.setItem('multipr_daily_limit','{}');sessionStorage.setItem('multipr_target_platform','ig');if(window.location.pathname.includes('/tasks')){{window.__multiprGasFarm&&window.__multiprGasFarm();}}else{{sessionStorage.setItem('multipr_gas_farm','1');window.location.href='https://pr.social/tasks';}}",
                                        dl, dl
                                    ));
                                }
                            }
                        }
                        // Isi slot kosong sampai MAX_ACTIVE_WINDOWS
                        while active_order.len() < MAX_ACTIVE_WINDOWS && !queue_pending.is_empty() {
                            let next_id = queue_pending.remove(0);
                            if let Some(prof) = profiles.iter().find(|p| p.id == next_id) {
                                if lightwarp::verify_profile_tunnel(&prof.proxy_type, &prof.proxy_host, &prof.proxy_port, &warp_status).is_ok() {
                                    if let Ok(mut inst) = spawn_account_webview(&window, prof, &proxy, &warp_status) {
                                        inst.is_farming = true;
                                        let dl = prof.daily_limit;
                                        let _ = inst.pr_webview.evaluate_script(&format!(
                                            "sessionStorage.setItem('multipr_daily_limit','{}');sessionStorage.setItem('multipr_target_platform','ig');sessionStorage.setItem('multipr_gas_farm','1');window.location.href='https://pr.social/tasks';",
                                            dl
                                        ));
                                        instances.insert(next_id.clone(), inst);
                                        active_order.push(next_id.clone());
                                        focused_id = Some(next_id);
                                    }
                                }
                            }
                        }
                        last_error = Some(format!("Antrean Gas Semua aktif ({} berjalan, {} menunggu).", active_order.len(), queue_pending.len()));
                        relayout_webviews(&window, &carousel_bar, &instances, &active_order, &layout_mode, focused_id.as_deref());
                        push_state_full(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref(), queue_running, queue_pending.len());
                    }
                    "stop_all" => {
                        queue_running = false;
                        queue_pending.clear();
                        for inst in instances.values_mut() {
                            if inst.is_farming {
                                inst.is_farming = false;
                                inst.pending_ig_follow = false;
                                inst.pending_ig_like = false;
                                inst.pending_ig_warmup = false;
                                inst.stop_reason = Some("Dihentikan serentak oleh user.".to_string());
                                let _ = inst.pr_webview.evaluate_script("window.__multiprStopFarm && window.__multiprStopFarm();");
                                if let Some(ig_wv) = &inst.ig_webview {
                                    let _ = ig_wv.evaluate_script(
                                        "window.__multiprStopped = true; window.__multiprFollowing = false; window.__multiprLiking = false; window.__multiprWarmingUp = false;",
                                    );
                                }
                            }
                        }
                        push_state_full(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref(), queue_running, queue_pending.len());
                    }
                    "import_proxies" => {
                        if let Some(raw) = msg.proxies_text {
                            let lines: Vec<&str> = raw.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
                            let mut applied = 0usize;
                            for (idx, line) in lines.iter().enumerate() {
                                if idx >= profiles.len() {
                                    break;
                                }
                                let parts: Vec<&str> = line.split(':').collect();
                                if parts.len() >= 2 {
                                    profiles[idx].proxy_type = "http".to_string();
                                    profiles[idx].proxy_host = parts[0].to_string();
                                    profiles[idx].proxy_port = parts[1].to_string();
                                    if parts.len() >= 4 {
                                        profiles[idx].proxy_user = parts[2].to_string();
                                        profiles[idx].proxy_pass = parts[3].to_string();
                                    }
                                    applied += 1;
                                }
                            }
                            save_profiles(&profiles);
                            last_error = Some(format!("Berhasil import {} proxy ke profil.", applied));
                            push_state_full(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref(), queue_running, queue_pending.len());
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
                    if inst.pending_ig_warmup {
                        inst.pending_ig_warmup = false;
                        if let Some(ig_wv) = &inst.ig_webview {
                            let _ = ig_wv.evaluate_script(
                                "window.__multiprWarmupIg && window.__multiprWarmupIg();",
                            );
                        }
                    } else if inst.pending_ig_like {
                        inst.pending_ig_like = false;
                        if let Some(ig_wv) = &inst.ig_webview {
                            let _ = ig_wv.evaluate_script(
                                "window.__multiprLikeIg && window.__multiprLikeIg();",
                            );
                        }
                    } else if inst.pending_ig_follow {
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
                        &window, &carousel_bar,
                        &instances,
                        &active_order,
                        &layout_mode,
                        focused_id.as_deref(),
                    );
                    last_error = Some(closed_reasons.join(" | "));
                }
                push_state(&sidebar, &carousel_bar, &profiles, &active_order, &instances, &layout_mode, focused_id.as_deref(), &warp_status, last_error.as_deref());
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
                    "pr_follow_ig" | "pr_like_ig" | "ig_follow_confirmed" | "ig_like_confirmed"
                    | "cdp_click" | "farming_stopped" | "sync_daily_count" => {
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
        pending_ig_like: false,
        pending_ig_warmup: false,
        is_farming: false,
        stop_reason: None,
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
    carousel_bar: &WebView,
    instances: &HashMap<String, AccountInstance>,
    active_order: &[String],
    layout_mode: &str,
    focused_id: Option<&str>,
) {
    let size = window.inner_size().to_logical::<f64>(window.scale_factor());
    let area_x = SIDEBAR_WIDTH;
    let area_w = (size.width - SIDEBAR_WIDTH).max(200.0);
    let area_h = size.height.max(200.0);

    let show_carousel = layout_mode == "carousel" && !active_order.is_empty();
    let _ = carousel_bar.set_visible(show_carousel);
    if show_carousel {
        let _ = carousel_bar.set_bounds(Rect {
            position: WryPos::new(area_x, 0.0).into(),
            size: WrySize::new(area_w, CAROUSEL_BAR_HEIGHT).into(),
        });
    }

    if active_order.is_empty() {
        return;
    }

    if layout_mode == "carousel" {
        let target_id = focused_id.or_else(|| active_order.last().map(|s| s.as_str()));
        let active_idx = target_id
            .and_then(|tid| active_order.iter().position(|id| id == tid))
            .unwrap_or(active_order.len().saturating_sub(1));

        let top_y = CAROUSEL_BAR_HEIGHT + 12.0;
        let card_h = (area_h - top_y - 14.0).max(220.0);
        let has_prev = active_idx > 0;
        let has_next = active_idx + 1 < active_order.len();
        let peek_w = if active_order.len() > 1 { 56.0 } else { 0.0 };
        let gap = 14.0;
        let left_margin = if has_prev { peek_w + gap } else { 14.0 };
        let right_margin = if has_next { peek_w + gap } else { 14.0 };
        let center_w = (area_w - left_margin - right_margin).max(320.0);
        let center_x = area_x + left_margin;

        for (idx, id) in active_order.iter().enumerate() {
            if let Some(inst) = instances.get(id) {
                if idx == active_idx {
                    let rect = Rect {
                        position: WryPos::new(center_x, top_y).into(),
                        size: WrySize::new(center_w, card_h).into(),
                    };
                    apply_instance_bounds(inst, true, rect);
                } else if has_prev && idx + 1 == active_idx {
                    // Kartu sebelumnya mengintip di sisi kiri (efek carousel bertumpuk)
                    let peek_h = (card_h - 32.0).max(180.0);
                    let rect = Rect {
                        position: WryPos::new(area_x + 8.0, top_y + 16.0).into(),
                        size: WrySize::new(peek_w - 8.0, peek_h).into(),
                    };
                    apply_instance_bounds(inst, true, rect);
                } else if has_next && idx == active_idx + 1 {
                    // Kartu berikutnya mengintip di sisi kanan (efek carousel bertumpuk)
                    let peek_h = (card_h - 32.0).max(180.0);
                    let rect = Rect {
                        position: WryPos::new(center_x + center_w + gap, top_y + 16.0).into(),
                        size: WrySize::new(peek_w - 8.0, peek_h).into(),
                    };
                    apply_instance_bounds(inst, true, rect);
                } else {
                    let rect = Rect {
                        position: WryPos::new(center_x, top_y).into(),
                        size: WrySize::new(center_w, card_h).into(),
                    };
                    apply_instance_bounds(inst, false, rect);
                }
            }
        }
        return;
    }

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

    // Split2: 2 kolom vertikal (cocok 2-4 akun)
    if layout_mode == "split2" {
        let gap = 2.0;
        let count = active_order.len();
        let col_w = (area_w - gap) / 2.0;
        
        for (idx, id) in active_order.iter().enumerate() {
            if let Some(inst) = instances.get(id) {
                let col = idx % 2;
                let row = idx / 2;
                let rows_total = (count + 1) / 2;
                let cell_h = area_h / (rows_total as f64);
                let x = area_x + (col as f64) * (col_w + gap);
                let y = (row as f64) * cell_h;
                let rect = Rect {
                    position: WryPos::new(x, y).into(),
                    size: WrySize::new(col_w, cell_h).into(),
                };
                apply_instance_bounds(inst, true, rect);
            }
        }
        return;
    }

    // Split3: 3 kolom vertikal (cocok 3-6 akun)
    if layout_mode == "split3" {
        let gap = 2.0;
        let count = active_order.len();
        let col_w = (area_w - 2.0 * gap) / 3.0;
        
        for (idx, id) in active_order.iter().enumerate() {
            if let Some(inst) = instances.get(id) {
                let col = idx % 3;
                let row = idx / 3;
                let rows_total = (count + 2) / 3;
                let cell_h = area_h / (rows_total as f64);
                let x = area_x + (col as f64) * (col_w + gap);
                let y = (row as f64) * cell_h;
                let rect = Rect {
                    position: WryPos::new(x, y).into(),
                    size: WrySize::new(col_w, cell_h).into(),
                };
                apply_instance_bounds(inst, true, rect);
            }
        }
        return;
    }

    // Split4: 4 kolom vertikal (cocok 4 akun sejajar)
    if layout_mode == "split4" {
        let gap = 2.0;
        let count = active_order.len();
        let col_w = (area_w - 3.0 * gap) / 4.0;

        for (idx, id) in active_order.iter().enumerate() {
            if let Some(inst) = instances.get(id) {
                let col = idx % 4;
                let row = idx / 4;
                let rows_total = (count + 3) / 4;
                let cell_h = area_h / (rows_total as f64);
                let x = area_x + (col as f64) * (col_w + gap);
                let y = (row as f64) * cell_h;
                let rect = Rect {
                    position: WryPos::new(x, y).into(),
                    size: WrySize::new(col_w, cell_h).into(),
                };
                apply_instance_bounds(inst, true, rect);
            }
        }
        return;
    }

    // Grid layout auto: seimbang & responsif tanpa ruang hitam kosong
    // (1 akun = 1x1, 2 akun = 2x1, 3 akun = 3x1, 4 akun = 2x2, 5-6 akun = 3x2, 7+ = 3x3)
    let count = active_order.len();
    let gap = 6.0;
    let pad = 6.0;
    let inner_w = (area_w - pad * 2.0).max(100.0);
    let inner_h = (area_h - pad * 2.0).max(100.0);
    let (cols, rows) = if count == 1 {
        (1, 1)
    } else if count == 2 {
        (2, 1)
    } else if count == 3 {
        (3, 1)
    } else if count == 4 {
        (2, 2)
    } else if count <= 6 {
        (3, 2)
    } else {
        (3, 3)
    };

    let total_gap_w = (cols - 1) as f64 * gap;
    let total_gap_h = (rows - 1) as f64 * gap;
    let cell_w = (inner_w - total_gap_w) / (cols as f64);
    let cell_h = (inner_h - total_gap_h) / (rows as f64);

    for (idx, id) in active_order.iter().enumerate() {
        if let Some(inst) = instances.get(id) {
            let col = idx % cols;
            let row = idx / cols;
            let x = area_x + pad + (col as f64) * (cell_w + gap);
            let y = pad + (row as f64) * (cell_h + gap);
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
    carousel_bar: &WebView,
    profiles: &[Profile],
    active_order: &[String],
    instances: &HashMap<String, AccountInstance>,
    layout_mode: &str,
    focused_id: Option<&str>,
    warp: &WarpStatus,
    last_error: Option<&str>,
) {
    push_state_full(sidebar, carousel_bar, profiles, active_order, instances, layout_mode, focused_id, warp, last_error, false, 0);
}

fn push_state_full(
    sidebar: &WebView,
    carousel_bar: &WebView,
    profiles: &[Profile],
    active_order: &[String],
    instances: &HashMap<String, AccountInstance>,
    layout_mode: &str,
    focused_id: Option<&str>,
    warp: &WarpStatus,
    last_error: Option<&str>,
    queue_running: bool,
    queue_remaining: usize,
) {
    let farming_ids: Vec<String> = instances
        .iter()
        .filter(|(_, inst)| inst.is_farming)
        .map(|(id, _)| id.clone())
        .collect();
    let stop_reasons: HashMap<String, String> = instances
        .iter()
        .filter_map(|(id, inst)| inst.stop_reason.as_ref().map(|r| (id.clone(), r.clone())))
        .collect();
    let active_tabs: HashMap<String, String> = instances
        .iter()
        .map(|(id, inst)| (id.clone(), inst.active_tab.clone()))
        .collect();
    let daily_counts: HashMap<String, (u32, u32, u32)> = {
        let path = profile::data_root().join("daily_follows.json");
        let today = local_date_key();
        std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<HashMap<String, DailyCounts>>(&s).ok())
            .unwrap_or_default()
            .into_iter()
            .filter(|(_, dc)| dc.date == today)
            .map(|(id, dc)| (id, (dc.ig, dc.ig_like, dc.x)))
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
        stop_reasons,
        queue_running,
        queue_remaining,
    };
    if let Ok(json) = serde_json::to_string(&state) {
        let js = format!("window.renderState && window.renderState({});", json);
        let _ = sidebar.evaluate_script(&js);
    }

    #[derive(Serialize)]
    struct CarouselItem<'a> {
        id: &'a str,
        name: &'a str,
        tab: &'a str,
        farming: bool,
    }
    #[derive(Serialize)]
    struct CarouselState<'a> {
        items: Vec<CarouselItem<'a>>,
        #[serde(rename = "focusedId")]
        focused_id: Option<&'a str>,
    }
    let carousel_items: Vec<CarouselItem> = active_order
        .iter()
        .filter_map(|id| {
            let prof = profiles.iter().find(|p| &p.id == id)?;
            let inst = instances.get(id)?;
            Some(CarouselItem {
                id: id.as_str(),
                name: prof.name.as_str(),
                tab: inst.active_tab.as_str(),
                farming: inst.is_farming,
            })
        })
        .collect();
    let c_state = CarouselState {
        items: carousel_items,
        focused_id,
    };
    if let Ok(c_json) = serde_json::to_string(&c_state) {
        let c_js = format!("window.renderCarousel && window.renderCarousel({});", c_json);
        let _ = carousel_bar.evaluate_script(&c_js);
    }
}

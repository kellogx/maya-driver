use crate::mouse::{MayaXDriver, MouseStatus};
use crate::updater;
use crate::UserEvent;
use serde::Deserialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tao::event_loop::EventLoopProxy;
use tiny_http::{Header, Response, Server, StatusCode};

static HTML_CONTENT: &str = include_str!("web/index.html");
static ICON_192: &[u8] = include_bytes!("web/icon-192.png");

const OFFICIAL_FIRMWARE_HUB_URL: &str = "https://www.lamzu.net/";
const SKIN_KEYS: [&str; 3] = ["purple", "black", "white"];
const SKIN_EXTS: [(&str, &str); 5] = [
    ("png", "image/png"),
    ("webp", "image/webp"),
    ("svg", "image/svg+xml"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
];

#[derive(Deserialize)]
struct SetDpiReq {
    stage: u8,
}

#[derive(Deserialize)]
struct SetPollingReq {
    hz: u16,
}

#[derive(Deserialize)]
struct SetDebounceReq {
    ms: u8,
}

#[derive(Deserialize)]
struct SetLodReq {
    lod: f32,
}

#[derive(Deserialize)]
struct SetSleepReq {
    sec: u16,
}

#[derive(Deserialize)]
struct SetToggleReq {
    enabled: bool,
}

fn is_allowed_skin_key(key: &str) -> bool {
    SKIN_KEYS.contains(&key)
}

fn resolve_skin_file_in_dir(dir: &Path, key: &str) -> Option<(PathBuf, &'static str)> {
    if !is_allowed_skin_key(key) {
        return None;
    }

    for (ext, mime) in SKIN_EXTS {
        let candidate = dir.join(format!("{key}.{ext}"));
        if candidate.is_file() {
            return Some((candidate, mime));
        }
    }

    let legacy = dir.join(format!("maya_x_{key}.png"));
    if legacy.is_file() {
        return Some((legacy, "image/png"));
    }

    None
}

pub fn start_server_background(
    driver: Arc<Mutex<MayaXDriver>>,
    shared_cache: Arc<RwLock<Option<MouseStatus>>>,
    proxy: EventLoopProxy<UserEvent>,
) -> Result<u16, String> {
    let mut server = None;
    let mut bound_port = 4848;
    for port in 4848..4860 {
        if let Ok(s) = Server::http(&format!("127.0.0.1:{port}")) {
            server = Some(s);
            bound_port = port;
            break;
        }
    }
    let server = match server {
        Some(s) => s,
        None => Server::http("127.0.0.1:0").map_err(|e| format!("Failed to bind server: {e}"))?,
    };
    let actual_port = server
        .server_addr()
        .to_ip()
        .map(|a| a.port())
        .unwrap_or(bound_port);

    std::thread::spawn(move || {
        handle_incoming_requests(server, driver, shared_cache, proxy);
    });

    Ok(actual_port)
}

fn handle_incoming_requests(
    server: Server,
    driver: Arc<Mutex<MayaXDriver>>,
    shared_cache: Arc<RwLock<Option<MouseStatus>>>,
    proxy: EventLoopProxy<UserEvent>,
) {
    let json_header = Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]).unwrap();
    let html_header =
        Header::from_bytes(&b"Content-Type"[..], &b"text/html; charset=utf-8"[..]).unwrap();
    let png_header = Header::from_bytes(&b"Content-Type"[..], &b"image/png"[..]).unwrap();
    let cache_header = Header::from_bytes(
        &b"Cache-Control"[..],
        &b"no-store, no-cache, must-revalidate"[..],
    )
    .unwrap();

    for mut req in server.incoming_requests() {
        let path = req.url().split('?').next().unwrap_or("/");
        let is_get =
            req.method() == &tiny_http::Method::Get || req.method() == &tiny_http::Method::Head;

        if is_get {
            match path {
                "/" | "/index.html" => {
                    let resp = Response::from_string(HTML_CONTENT)
                        .with_header(html_header.clone())
                        .with_header(cache_header.clone());
                    let _ = req.respond(resp);
                    continue;
                }
                "/icon-192.png" | "/icon.png" => {
                    let resp = Response::from_data(ICON_192)
                        .with_header(png_header.clone())
                        .with_header(cache_header.clone());
                    let _ = req.respond(resp);
                    continue;
                }
                "/skins/purple" | "/skins/black" | "/skins/white" => {
                    let key = path.trim_start_matches("/skins/");
                    let dir = crate::skins_dir();
                    if let Some((file_path, mime)) = resolve_skin_file_in_dir(&dir, key) {
                        if let Ok(bytes) = std::fs::read(&file_path) {
                            let content_type =
                                Header::from_bytes(&b"Content-Type"[..], mime.as_bytes()).unwrap();
                            let resp = Response::from_data(bytes)
                                .with_header(content_type)
                                .with_header(cache_header.clone());
                            let _ = req.respond(resp);
                            continue;
                        }
                    }
                    let _ = req.respond(Response::empty(404));
                    continue;
                }
                "/api/skins" => {
                    let dir = crate::skins_dir();
                    let purple = resolve_skin_file_in_dir(&dir, "purple").is_some();
                    let black = resolve_skin_file_in_dir(&dir, "black").is_some();
                    let white = resolve_skin_file_in_dir(&dir, "white").is_some();
                    let body = json!({
                        "skins_dir": dir.to_string_lossy(),
                        "available": {
                            "purple": purple,
                            "black": black,
                            "white": white,
                        },
                        "has_any": purple || black || white,
                    })
                    .to_string();
                    let resp = Response::from_string(body)
                        .with_header(json_header.clone())
                        .with_header(cache_header.clone());
                    let _ = req.respond(resp);
                    continue;
                }
                "/api/update/check" => {
                    let result = updater::check_for_update();
                    let body = serde_json::to_string(&result).unwrap_or_else(|_| {
                        json!({"status": "error", "message": "Serialization failed"}).to_string()
                    });
                    let resp = Response::from_string(body)
                        .with_header(json_header.clone())
                        .with_header(cache_header.clone());
                    let _ = req.respond(resp);
                    continue;
                }
                "/api/status" => {
                    // Fast path: read from RwLock without contending on the USB HID Mutex
                    let cached = shared_cache.read().ok().and_then(|g| g.clone());
                    let status_res = if let Some(s) = cached {
                        Ok(s)
                    } else {
                        let mut driver_guard = match driver.lock() {
                            Ok(g) => g,
                            Err(p) => p.into_inner(),
                        };
                        driver_guard.read_status()
                    };
                    respond_status(req, status_res, &json_header);
                    continue;
                }
                "/api/autostart" => {
                    let enabled = crate::is_autostart_enabled();
                    let body = json!({ "enabled": enabled }).to_string();
                    let resp = Response::from_string(body).with_header(json_header.clone());
                    let _ = req.respond(resp);
                    continue;
                }
                _ => {}
            }
        }

        match (req.method(), path) {
            (&tiny_http::Method::Post, "/api/show") => {
                let _ = proxy.send_event(UserEvent::ShowWindow);
                let resp = Response::from_string(json!({"status": "ok"}).to_string())
                    .with_header(json_header.clone());
                let _ = req.respond(resp);
            }
            (&tiny_http::Method::Post, "/api/open-skins-folder") => {
                let dir = crate::skins_dir();
                let _ = std::fs::create_dir_all(&dir);
                match Command::new("explorer.exe").arg(&dir).spawn() {
                    Ok(_) => {
                        let body = json!({
                            "status": "ok",
                            "path": dir.to_string_lossy(),
                        })
                        .to_string();
                        let resp = Response::from_string(body).with_header(json_header.clone());
                        let _ = req.respond(resp);
                    }
                    Err(e) => {
                        let body = json!({ "error": e.to_string() }).to_string();
                        let resp = Response::from_string(body)
                            .with_status_code(StatusCode(500))
                            .with_header(json_header.clone());
                        let _ = req.respond(resp);
                    }
                }
            }
            (&tiny_http::Method::Post, "/api/open-firmware-hub") => {
                match Command::new("cmd")
                    .args(["/C", "start", "", OFFICIAL_FIRMWARE_HUB_URL])
                    .spawn()
                {
                    Ok(_) => {
                        let body = json!({
                            "status": "ok",
                            "url": OFFICIAL_FIRMWARE_HUB_URL,
                        })
                        .to_string();
                        let resp = Response::from_string(body).with_header(json_header.clone());
                        let _ = req.respond(resp);
                    }
                    Err(e) => {
                        let body = json!({ "error": e.to_string() }).to_string();
                        let resp = Response::from_string(body)
                            .with_status_code(StatusCode(500))
                            .with_header(json_header.clone());
                        let _ = req.respond(resp);
                    }
                }
            }
            (&tiny_http::Method::Post, "/api/update/apply") => {
                match updater::download_and_apply_update() {
                    Ok(version) => {
                        let body = json!({
                            "status": "restarting",
                            "version": version,
                        })
                        .to_string();
                        let resp = Response::from_string(body).with_header(json_header.clone());
                        let _ = req.respond(resp);
                        let proxy_exit = proxy.clone();
                        std::thread::spawn(move || {
                            std::thread::sleep(Duration::from_millis(150));
                            let _ = proxy_exit.send_event(UserEvent::QuitForUpdate);
                        });
                    }
                    Err(e) => {
                        let body = json!({ "status": "error", "error": e }).to_string();
                        let resp = Response::from_string(body)
                            .with_status_code(StatusCode(500))
                            .with_header(json_header.clone());
                        let _ = req.respond(resp);
                    }
                }
            }
            (&tiny_http::Method::Post, "/api/set-autostart") => {
                let mut body = String::new();
                let _ = req.as_reader().read_to_string(&mut body);
                if let Ok(payload) = serde_json::from_str::<SetToggleReq>(&body) {
                    match crate::set_autostart_enabled(payload.enabled) {
                        Ok(_) => {
                            let _ = proxy.send_event(UserEvent::SyncAutostart(payload.enabled));
                            let resp_body =
                                json!({"status": "ok", "enabled": payload.enabled}).to_string();
                            let resp =
                                Response::from_string(resp_body).with_header(json_header.clone());
                            let _ = req.respond(resp);
                        }
                        Err(e) => {
                            let resp_body = json!({"error": e}).to_string();
                            let resp = Response::from_string(resp_body)
                                .with_status_code(StatusCode(500))
                                .with_header(json_header.clone());
                            let _ = req.respond(resp);
                        }
                    }
                } else {
                    let _ = req.respond(Response::empty(400));
                }
            }
            (&tiny_http::Method::Post, "/api/set-dpi") => {
                let mut body = String::new();
                let _ = req.as_reader().read_to_string(&mut body);
                if let Ok(payload) = serde_json::from_str::<SetDpiReq>(&body) {
                    let mut driver_guard = match driver.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    let res = driver_guard.set_active_dpi(payload.stage);
                    respond_status(req, res, &json_header);
                } else {
                    let _ = req.respond(Response::empty(400));
                }
            }
            (&tiny_http::Method::Post, "/api/set-polling") => {
                let mut body = String::new();
                let _ = req.as_reader().read_to_string(&mut body);
                if let Ok(payload) = serde_json::from_str::<SetPollingReq>(&body) {
                    let mut driver_guard = match driver.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    let res = driver_guard.set_polling_rate(payload.hz);
                    respond_status(req, res, &json_header);
                } else {
                    let _ = req.respond(Response::empty(400));
                }
            }
            (&tiny_http::Method::Post, "/api/set-debounce") => {
                let mut body = String::new();
                let _ = req.as_reader().read_to_string(&mut body);
                if let Ok(payload) = serde_json::from_str::<SetDebounceReq>(&body) {
                    let mut driver_guard = match driver.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    let res = driver_guard.set_debounce(payload.ms);
                    respond_status(req, res, &json_header);
                } else {
                    let _ = req.respond(Response::empty(400));
                }
            }
            (&tiny_http::Method::Post, "/api/set-lod") => {
                let mut body = String::new();
                let _ = req.as_reader().read_to_string(&mut body);
                if let Ok(payload) = serde_json::from_str::<SetLodReq>(&body) {
                    let mut driver_guard = match driver.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    let res = driver_guard.set_lod(payload.lod);
                    respond_status(req, res, &json_header);
                } else {
                    let _ = req.respond(Response::empty(400));
                }
            }
            (&tiny_http::Method::Post, "/api/set-sleep") => {
                let mut body = String::new();
                let _ = req.as_reader().read_to_string(&mut body);
                if let Ok(payload) = serde_json::from_str::<SetSleepReq>(&body) {
                    let mut driver_guard = match driver.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    let res = driver_guard.set_sleep_sec(payload.sec);
                    respond_status(req, res, &json_header);
                } else {
                    let _ = req.respond(Response::empty(400));
                }
            }
            (&tiny_http::Method::Post, "/api/set-motion-sync") => {
                let mut body = String::new();
                let _ = req.as_reader().read_to_string(&mut body);
                if let Ok(payload) = serde_json::from_str::<SetToggleReq>(&body) {
                    let mut driver_guard = match driver.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    let res = driver_guard.set_motion_sync(payload.enabled);
                    respond_status(req, res, &json_header);
                } else {
                    let _ = req.respond(Response::empty(400));
                }
            }
            (&tiny_http::Method::Post, "/api/set-angle-snap") => {
                let mut body = String::new();
                let _ = req.as_reader().read_to_string(&mut body);
                if let Ok(payload) = serde_json::from_str::<SetToggleReq>(&body) {
                    let mut driver_guard = match driver.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    let res = driver_guard.set_angle_snap(payload.enabled);
                    respond_status(req, res, &json_header);
                } else {
                    let _ = req.respond(Response::empty(400));
                }
            }
            (&tiny_http::Method::Post, "/api/set-ripple") => {
                let mut body = String::new();
                let _ = req.as_reader().read_to_string(&mut body);
                if let Ok(payload) = serde_json::from_str::<SetToggleReq>(&body) {
                    let mut driver_guard = match driver.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    let res = driver_guard.set_ripple_control(payload.enabled);
                    respond_status(req, res, &json_header);
                } else {
                    let _ = req.respond(Response::empty(400));
                }
            }
            _ => {
                let _ = req.respond(Response::empty(404));
            }
        }
    }
}

fn respond_status(
    req: tiny_http::Request,
    res: Result<MouseStatus, String>,
    json_header: &Header,
) {
    match res {
        Ok(status) => {
            let json = serde_json::to_string(&status).unwrap_or_default();
            let resp = Response::from_string(json).with_header(json_header.clone());
            let _ = req.respond(resp);
        }
        Err(e) => {
            let body = json!({ "error": e }).to_string();
            let resp = Response::from_string(body)
                .with_status_code(StatusCode(500))
                .with_header(json_header.clone());
            let _ = req.respond(resp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_skin_key_allowlist() {
        assert!(is_allowed_skin_key("purple"));
        assert!(is_allowed_skin_key("black"));
        assert!(is_allowed_skin_key("white"));
        assert!(!is_allowed_skin_key("../secret"));
        assert!(!is_allowed_skin_key("purple.png"));
        assert!(!is_allowed_skin_key("red"));
        assert!(!is_allowed_skin_key(""));
    }

    #[test]
    fn test_resolve_skin_file_in_dir() {
        let dir = std::env::temp_dir().join(format!(
            "maya_driver_skin_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        assert!(resolve_skin_file_in_dir(&dir, "purple").is_none());
        assert!(resolve_skin_file_in_dir(&dir, "../purple").is_none());

        let legacy_path = dir.join("maya_x_black.png");
        std::fs::write(&legacy_path, b"fake").unwrap();
        let resolved_legacy = resolve_skin_file_in_dir(&dir, "black").unwrap();
        assert_eq!(resolved_legacy.0, legacy_path);
        assert_eq!(resolved_legacy.1, "image/png");

        let preferred_path = dir.join("purple.webp");
        std::fs::write(&preferred_path, b"fake").unwrap();
        let resolved_pref = resolve_skin_file_in_dir(&dir, "purple").unwrap();
        assert_eq!(resolved_pref.0, preferred_path);
        assert_eq!(resolved_pref.1, "image/webp");

        let _ = std::fs::remove_dir_all(&dir);
    }
}

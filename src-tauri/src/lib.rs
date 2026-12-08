use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Mutex;
use std::time::Duration;
use tauri::{Manager, State};
use tauri_plugin_shell::process::CommandChild;

struct AuthState {
    token: String,
}

struct SidecarState {
    child: Mutex<Option<CommandChild>>,
}

#[derive(serde::Serialize)]
struct RpcProxyRes {
    status: u16,
    body: String,
}

#[tauri::command]
fn get_rpc_token(state: State<'_, AuthState>) -> String {
    state.token.clone()
}

#[tauri::command]
async fn rpc_proxy(
    path: String,
    method: String,
    body: Option<String>,
    state: State<'_, AuthState>,
) -> Result<RpcProxyRes, String> {
    if !path.starts_with('/') || path.contains('\r') || path.contains('\n') || path.contains(' ') {
        return Err("Invalid API path".to_string());
    }
    let token = state.token.clone();

    tauri::async_runtime::spawn_blocking(move || {
        let addr: SocketAddr = "127.0.0.1:12001".parse().unwrap();
        let mut stream =
            TcpStream::connect_timeout(&addr, Duration::from_secs(5)).map_err(|e| e.to_string())?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

        let body_bytes = body.as_deref().unwrap_or("").as_bytes();
        let req_head = if method.eq_ignore_ascii_case("POST") {
            format!(
                "POST /api{path} HTTP/1.0\r\nHost: 127.0.0.1:12001\r\nAuthorization: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body_bytes.len()
            )
        } else {
            format!(
                "GET /api{path} HTTP/1.0\r\nHost: 127.0.0.1:12001\r\nAuthorization: {token}\r\nConnection: close\r\n\r\n"
            )
        };

        stream
            .write_all(req_head.as_bytes())
            .map_err(|e| e.to_string())?;
        if !body_bytes.is_empty() {
            stream.write_all(body_bytes).map_err(|e| e.to_string())?;
        }
        stream.flush().map_err(|e| e.to_string())?;

        let mut raw_resp = Vec::new();
        stream
            .read_to_end(&mut raw_resp)
            .map_err(|e| e.to_string())?;

        let sep = raw_resp
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| "Malformed HTTP response".to_string())?;
        let head_str = String::from_utf8_lossy(&raw_resp[..sep]);
        let status = head_str
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse::<u16>().ok())
            .unwrap_or(500);
        let resp_body = String::from_utf8_lossy(&raw_resp[sep + 4..]).into_owned();

        Ok(RpcProxyRes {
            status,
            body: resp_body,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let pid = std::process::id() as u128;
    let ptr = &now as *const _ as u128;
    let token = format!("{:032x}{:032x}", now ^ ptr, pid ^ now);

    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { .. } = event {
                let state = window.state::<SidecarState>();
                if let Ok(mut lock) = state.child.lock() {
                    if let Some(child) = lock.take() {
                        let _ = child.kill();
                    }
                }
                window.app_handle().exit(0);
            }
        })
        .setup({
            let safe_token = token.clone();
            move |app| {
                use tauri_plugin_shell::ShellExt;

                let app_data_dir = app
                    .path()
                    .app_data_dir()
                    .expect("Failed to get app data directory");
                if !app_data_dir.exists() {
                    let _ = std::fs::create_dir_all(&app_data_dir);
                }

                let (_rx, child) = app
                    .shell()
                    .sidecar("quantum-btc")
                    .expect("Failed to initialize sidecar configuration")
                    .current_dir(app_data_dir)
                    .env("QBTC_RPC_TOKEN", &safe_token)
                    .spawn()
                    .expect("Failed to spawn Q-BTC Core node");

                app.manage(SidecarState {
                    child: Mutex::new(Some(child)),
                });

                println!("✅ Q-BTC Mainnet Node sidecar launched with Security Token.");
                Ok(())
            }
        })
        .manage(AuthState { token })
        .invoke_handler(tauri::generate_handler![get_rpc_token, rpc_proxy])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
use std::{
    os::unix::{ffi::OsStrExt, fs::FileTypeExt},
    path::Path,
    time::Duration,
};

use async_trait::async_trait;
use log::{debug, error, info, warn};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    process::Command,
};
use vpn_geo_app::{
    AppError, AppResult,
    ports::{ManagerApplyPlan, ManagerGateway, SystemApplyGateway},
};
use vpn_geo_domain::model::ApplyReport;

use super::{layout::SystemLayout, manager::SystemManagerGateway};

const MAX_REQUEST_BYTES: u64 = 4 * 1024 * 1024;

pub struct SystemApplyClient {
    layout: SystemLayout,
    direct: SystemManagerGateway,
    force_direct: bool,
}

impl SystemApplyClient {
    pub fn new(layout: SystemLayout) -> Self {
        Self {
            direct: SystemManagerGateway::new(layout.clone()),
            layout,
            force_direct: false,
        }
    }

    pub fn direct(layout: SystemLayout) -> Self {
        Self {
            direct: SystemManagerGateway::new(layout.clone()),
            layout,
            force_direct: true,
        }
    }

    async fn send(
        &self,
        request: &vpn_geo_app::ports::SystemApplyRequest,
    ) -> AppResult<Vec<ApplyReport>> {
        if self.force_direct || is_root() {
            return match request {
                vpn_geo_app::ports::SystemApplyRequest::Apply { plan } => {
                    self.direct.apply(plan).await
                }
                vpn_geo_app::ports::SystemApplyRequest::Restore => self.direct.restore().await,
            };
        }
        let socket = self.layout.helper_socket();
        match send_socket(&socket, request).await {
            Ok(response) => {
                if response.ok {
                    Ok(response.reports)
                } else {
                    Err(AppError::helper(response.message.unwrap_or_else(|| {
                        "system helper rejected request".to_owned()
                    })))
                }
            }
            Err(socket_error) => {
                debug!(
                    "helper socket unavailable at {}: {socket_error}",
                    socket.display()
                );
                self.send_via_sudo(request).await
            }
        }
    }

    async fn send_via_sudo(
        &self,
        request: &vpn_geo_app::ports::SystemApplyRequest,
    ) -> AppResult<Vec<ApplyReport>> {
        let real_home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        if self.layout.root() != Path::new("/") || real_home.as_deref() != Some(self.layout.home())
        {
            return Err(AppError::helper(
                "system helper is unavailable for an isolated layout",
            ));
        }
        let executable = std::env::current_exe()
            .map_err(|error| AppError::helper(format!("resolve current executable: {error}")))?;
        let payload = serde_json::to_vec(request)
            .map_err(|error| AppError::helper(format!("encode helper request: {error}")))?;
        let mut child = Command::new("sudo")
            .args(["-n"])
            .arg(executable)
            .arg("system-apply")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|error| AppError::helper(format!("start sudo helper fallback: {error}")))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(&payload)
                .await
                .map_err(|error| AppError::helper(format!("write sudo request: {error}")))?;
        }
        let output = tokio::time::timeout(Duration::from_secs(120), child.wait_with_output())
            .await
            .map_err(|_| AppError::Timeout("system helper".to_owned()))?
            .map_err(|error| AppError::helper(format!("wait for sudo helper: {error}")))?;
        if !output.status.success() {
            return Err(AppError::helper(format!(
                "sudo helper failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        let response: vpn_geo_app::ports::SystemApplyResponse =
            serde_json::from_slice(&output.stdout)
                .map_err(|error| AppError::helper(format!("decode sudo response: {error}")))?;
        if response.ok {
            Ok(response.reports)
        } else {
            Err(AppError::helper(
                response
                    .message
                    .unwrap_or_else(|| "system helper failed".to_owned()),
            ))
        }
    }
}

#[async_trait]
impl SystemApplyGateway for SystemApplyClient {
    async fn apply(&self, plan: &ManagerApplyPlan) -> AppResult<Vec<ApplyReport>> {
        self.send(&vpn_geo_app::ports::SystemApplyRequest::Apply { plan: plan.clone() })
            .await
    }

    async fn restore(&self) -> AppResult<Vec<ApplyReport>> {
        self.send(&vpn_geo_app::ports::SystemApplyRequest::Restore)
            .await
    }

    async fn available(&self) -> bool {
        if self.force_direct || is_root() {
            return true;
        }
        tokio::fs::metadata(self.layout.helper_socket())
            .await
            .map(|metadata| metadata.file_type().is_socket())
            .unwrap_or(false)
    }
}

pub async fn handle_system_apply_request(
    layout: &SystemLayout,
    request: vpn_geo_app::ports::SystemApplyRequest,
) -> vpn_geo_app::ports::SystemApplyResponse {
    let gateway = SystemManagerGateway::new(layout.clone());
    let result = match request {
        vpn_geo_app::ports::SystemApplyRequest::Apply { plan } => gateway.apply(&plan).await,
        vpn_geo_app::ports::SystemApplyRequest::Restore => gateway.restore().await,
    };
    match result {
        Ok(reports) => vpn_geo_app::ports::SystemApplyResponse {
            ok: true,
            reports,
            message: None,
        },
        Err(error) => vpn_geo_app::ports::SystemApplyResponse {
            ok: false,
            reports: Vec::new(),
            message: Some(error.to_string()),
        },
    }
}

pub async fn run_helper(layout: SystemLayout) -> AppResult<()> {
    let runtime_dir = layout.runtime_dir();
    tokio::fs::create_dir_all(&runtime_dir)
        .await
        .map_err(|error| AppError::io(format!("create {}: {error}", runtime_dir.display())))?;
    let socket = layout.helper_socket();
    if socket.exists() {
        let _ = tokio::fs::remove_file(&socket).await;
    }
    let listener = UnixListener::bind(&socket)
        .map_err(|error| AppError::io(format!("bind {}: {error}", socket.display())))?;
    configure_socket(&socket, layout.helper_group().as_deref())?;
    info!("vpn-geo system helper listening on {}", socket.display());

    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|error| AppError::io(format!("install SIGTERM handler: {error}")))?;
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = term.recv() => break,
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _)) => {
                        let layout = layout.clone();
                        tokio::spawn(async move {
                            if let Err(error) = handle_connection(stream, layout).await {
                                warn!("helper connection failed: {error}");
                            }
                        });
                    }
                    Err(error) => error!("helper accept failed: {error}"),
                }
            }
        }
    }
    let _ = tokio::fs::remove_file(&socket).await;
    Ok(())
}

async fn handle_connection(mut stream: UnixStream, layout: SystemLayout) -> AppResult<()> {
    let mut payload = Vec::new();
    (&mut stream)
        .take(MAX_REQUEST_BYTES)
        .read_to_end(&mut payload)
        .await
        .map_err(|error| AppError::helper(format!("read request: {error}")))?;
    if payload.len() as u64 >= MAX_REQUEST_BYTES {
        return Err(AppError::helper("helper request is too large"));
    }
    let response = match serde_json::from_slice::<vpn_geo_app::ports::SystemApplyRequest>(&payload)
    {
        Ok(request) => handle_system_apply_request(&layout, request).await,
        Err(error) => vpn_geo_app::ports::SystemApplyResponse {
            ok: false,
            reports: Vec::new(),
            message: Some(format!("invalid helper request: {error}")),
        },
    };
    let bytes = serde_json::to_vec(&response)
        .map_err(|error| AppError::helper(format!("encode response: {error}")))?;
    stream
        .write_all(&bytes)
        .await
        .map_err(|error| AppError::helper(format!("write response: {error}")))?;
    stream
        .shutdown()
        .await
        .map_err(|error| AppError::helper(format!("close response: {error}")))?;
    Ok(())
}

async fn send_socket(
    socket: &Path,
    request: &vpn_geo_app::ports::SystemApplyRequest,
) -> AppResult<vpn_geo_app::ports::SystemApplyResponse> {
    let mut stream = UnixStream::connect(socket)
        .await
        .map_err(|error| AppError::helper(format!("connect {}: {error}", socket.display())))?;
    let payload = serde_json::to_vec(request)
        .map_err(|error| AppError::helper(format!("encode helper request: {error}")))?;
    stream
        .write_all(&payload)
        .await
        .map_err(|error| AppError::helper(format!("write helper request: {error}")))?;
    stream
        .shutdown()
        .await
        .map_err(|error| AppError::helper(format!("finish helper request: {error}")))?;
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(120), stream.read_to_end(&mut response))
        .await
        .map_err(|_| AppError::Timeout("system helper".to_owned()))?
        .map_err(|error| AppError::helper(format!("read helper response: {error}")))?;
    serde_json::from_slice(&response)
        .map_err(|error| AppError::helper(format!("decode helper response: {error}")))
}

fn configure_socket(path: &Path, group: Option<&str>) -> AppResult<()> {
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| AppError::helper("socket path contains NUL"))?;
    let mut gid = 0;
    if let Some(group) = group {
        if let Some(found) = group_id(group) {
            gid = found;
        }
    }
    let result = unsafe {
        libc::chown(c_path.as_ptr(), 0, gid);
        libc::chmod(c_path.as_ptr(), if gid == 0 { 0o600 } else { 0o660 })
    };
    if result != 0 {
        return Err(AppError::helper(format!(
            "configure socket permissions: {}",
            std::io::Error::last_os_error()
        )));
    }
    Ok(())
}

fn group_id(name: &str) -> Option<u32> {
    let output = std::process::Command::new("getent")
        .args(["group", name])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    text.trim().split(':').nth(2)?.parse().ok()
}

fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

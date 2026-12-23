use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::thread;
use std::time::Duration;

/// Lightweight local HTTP proxy forwarder that injects `Proxy-Authorization: Basic ...`
/// so WebView2 never shows a native Windows username/password popup.
pub struct ProxyBridge {
    pub local_port: u16,
    running: Arc<AtomicBool>,
}

impl ProxyBridge {
    pub fn start(
        upstream_host: String,
        upstream_port: String,
        username: String,
        password: String,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let local_port = listener.local_addr()?.port();
        let running = Arc::new(AtomicBool::new(true));
        let running_clone = Arc::clone(&running);

        let auth_header = if !username.is_empty() {
            let token = STANDARD.encode(format!("{}:{}", username, password));
            Some(format!("Proxy-Authorization: Basic {}\r\n", token))
        } else {
            None
        };

        let upstream_addr = format!("{}:{}", upstream_host.trim(), upstream_port.trim());

        thread::spawn(move || {
            while running_clone.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((client, _)) => {
                        let addr = upstream_addr.clone();
                        let auth = auth_header.clone();
                        thread::spawn(move || {
                            let _ = handle_client(client, &addr, auth.as_deref());
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(25));
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self {
            local_port,
            running,
        })
    }
}

impl Drop for ProxyBridge {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
    }
}

fn handle_client(
    mut client: TcpStream,
    upstream_addr: &str,
    auth_header: Option<&str>,
) -> std::io::Result<()> {
    client.set_nonblocking(false)?;
    client.set_read_timeout(Some(Duration::from_secs(30)))?;

    let mut upstream = TcpStream::connect(upstream_addr)?;
    upstream.set_read_timeout(Some(Duration::from_secs(30)))?;

    // Read initial HTTP header from WebView2
    let mut buf = [0u8; 8192];
    let n = client.read(&mut buf)?;
    if n == 0 {
        return Ok(());
    }

    let request_data = &buf[..n];
    if let Some(auth) = auth_header {
        if let Some(header_end) = find_header_end(request_data) {
            let mut modified = Vec::with_capacity(n + auth.len());
            modified.extend_from_slice(&request_data[..header_end]);
            modified.extend_from_slice(auth.as_bytes());
            modified.extend_from_slice(&request_data[header_end..]);
            upstream.write_all(&modified)?;
        } else {
            upstream.write_all(request_data)?;
        }
    } else {
        upstream.write_all(request_data)?;
    }
    upstream.flush()?;

    // Pipe bidirectionally
    let mut client_read = client.try_clone()?;
    let mut upstream_write = upstream.try_clone()?;
    let t1 = thread::spawn(move || {
        let _ = std::io::copy(&mut client_read, &mut upstream_write);
    });

    let _ = std::io::copy(&mut upstream, &mut client);
    let _ = t1.join();
    Ok(())
}

fn find_header_end(data: &[u8]) -> Option<usize> {
    // Find first "\r\n\r\n" and insert right before the final "\r\n"
    data.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| pos + 2)
}

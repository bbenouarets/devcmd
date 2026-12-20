//! `devcmd expose <port>`: make a dev server on localhost briefly reachable
//! in the local network (e.g. for a phone) and show a QR code for it.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};

/// The QR code as text: two modules per character (▀ ▄ █), with a quiet zone.
pub fn qr_text(data: &str) -> Result<String> {
    let code = qrcode::QrCode::new(data.as_bytes()).map_err(|e| anyhow!("QR code: {e}"))?;
    let w = code.width();
    let dark = |x: isize, y: isize| {
        x >= 0
            && y >= 0
            && (x as usize) < w
            && (y as usize) < w
            && code[(x as usize, y as usize)] == qrcode::Color::Dark
    };
    let mut out = String::new();
    let q = 2isize;
    let mut y = -q;
    while y < w as isize + q {
        for x in -q..w as isize + q {
            // Light background, dark modules (works on dark terminals too).
            out.push(match (dark(x, y), dark(x, y + 1)) {
                (false, false) => '█',
                (true, false) => '▄',
                (false, true) => '▀',
                (true, true) => ' ',
            });
        }
        out.push('\n');
        y += 2;
    }
    Ok(out)
}

fn pipe(mut a: TcpStream, mut b: TcpStream) {
    let (mut a2, mut b2) = match (a.try_clone(), b.try_clone()) {
        (Ok(x), Ok(y)) => (x, y),
        _ => return,
    };
    let t = std::thread::spawn(move || {
        let _ = std::io::copy(&mut a2, &mut b2);
        let _ = b2.shutdown(std::net::Shutdown::Write);
    });
    let mut buf = [0u8; 32 * 1024];
    loop {
        match b.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if a.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
        }
    }
    let _ = a.shutdown(std::net::Shutdown::Write);
    let _ = t.join();
}

pub fn run(port: u16, minutes: u64, path: Option<String>) -> Result<()> {
    TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(2))
        .with_context(|| format!("nothing listens on localhost:{port}"))?;
    let ip = crate::util::primary_ip()
        .filter(|ip| !ip.is_loopback())
        .ok_or_else(|| anyhow!("no network address found"))?;
    if ip.is_ipv6() {
        bail!("only IPv4 networks are supported");
    }
    // Same port if free, else the next free one above.
    let listener = (0..20u16)
        .filter_map(|i| port.checked_add(if i == 0 { 0 } else { 10000 + i }))
        .find_map(|p| TcpListener::bind((ip, p)).ok())
        .ok_or_else(|| anyhow!("no free port on {ip}"))?;
    let lport = listener.local_addr()?.port();
    let path = path
        .map(|p| {
            if p.starts_with('/') {
                p
            } else {
                format!("/{p}")
            }
        })
        .unwrap_or_default();
    let url = format!("http://{ip}:{lport}{path}");
    println!("{}", qr_text(&url)?);
    println!("\x1b[32m●\x1b[0m \x1b[1m{url}\x1b[0m → localhost:{port}");
    println!(
        "\x1b[2m  reachable by everyone in this network for {minutes} min – Ctrl-C ends it earlier.\x1b[0m"
    );
    println!(
        "\x1b[2m  Dev servers often check the Host header: Vite needs server.allowedHosts / --host, Django ALLOWED_HOSTS.\x1b[0m"
    );
    let stop = Arc::new(AtomicBool::new(false));
    let conns = Arc::new(AtomicUsize::new(0));
    listener.set_nonblocking(true)?;
    let until = Instant::now() + Duration::from_secs(minutes.max(1) * 60);
    let mut last_report = 0;
    while Instant::now() < until && !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((client, from)) => {
                let _ = client.set_nonblocking(false);
                let n = conns.fetch_add(1, Ordering::Relaxed) + 1;
                if n == 1 || n - last_report >= 25 {
                    println!(
                        "\x1b[2m  {} connection(s), last from {}\x1b[0m",
                        n,
                        from.ip()
                    );
                    last_report = n;
                }
                std::thread::spawn(move || {
                    if let Ok(up) = TcpStream::connect(("127.0.0.1", port)) {
                        pipe(client, up);
                    }
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(100))
            }
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    println!("Time is up – localhost:{port} is no longer reachable from the network.");
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn qr() {
        let t = super::qr_text("http://192.168.1.2:5173").unwrap();
        let lines: Vec<&str> = t.lines().collect();
        assert!(lines.len() > 10);
        assert!(
            lines
                .iter()
                .all(|l| l.chars().count() == lines[0].chars().count())
        );
    }
}

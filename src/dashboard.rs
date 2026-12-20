//! `devcmd dashboard`: all devices at a glance – load, battery, builds,
//! containers, dev servers, vault sync – in the terminal or a local web page.

use std::io::Read;
use std::time::Duration;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use tiny_http::{Request, Response};

use crate::config::{Config, ShareKind};
use crate::sysinfo::{Stats, human_bytes};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Overview {
    pub name: String,
    pub version: String,
    pub platform: String,
    pub stats: Option<Stats>,
    /// None: not shared with the asking device.
    pub containers: Option<Vec<(String, String)>>,
    pub dev_servers: Option<Vec<(u16, String)>>,
    /// Vaults: (name, last sync, error, open conflicts) – this device only.
    pub vaults: Vec<(String, Option<u64>, Option<String>, usize)>,
    pub accepts_builds: bool,
    /// Load of the last hour (one sample a minute; empty without the service).
    pub history: Vec<crate::health::Sample>,
    /// Low disk space, sustained full load, throttling, service not running.
    pub warnings: Vec<crate::health::Warning>,
    #[serde(skip)]
    pub error: Option<String>,
}

fn containers() -> Vec<(String, String)> {
    let out = std::process::Command::new("docker")
        .args(["ps", "-a", "--format", "{{.Names}}\t{{.State}}"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
            .lines()
            .filter_map(|l| {
                l.split_once('\t')
                    .map(|(a, b)| (a.to_string(), b.to_string()))
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// What this device tells `client` ("local": everything).
pub fn local(client: &str) -> Overview {
    let cfg = Config::load().unwrap_or_default();
    let info = crate::build::local_info(cfg.allows(ShareKind::Builds, "x"));
    let stats = crate::sysinfo::stats();
    let history = crate::health::history();
    let mut o = Overview {
        name: cfg.device_name(),
        version: env!("CARGO_PKG_VERSION").into(),
        platform: info.platform(),
        warnings: crate::health::warnings(&stats, &history, client == "local"),
        stats: Some(stats),
        history,
        accepts_builds: cfg.build.accept,
        ..Default::default()
    };
    if cfg.allows(ShareKind::Docker, client) {
        o.containers = Some(containers());
    }
    if cfg.allows(ShareKind::Ports, client) {
        o.dev_servers = Some(
            crate::ports::local()
                .into_iter()
                .filter(|l| l.dev)
                .map(|l| {
                    (
                        l.port,
                        l.container
                            .map(|c| format!("docker: {c}"))
                            .unwrap_or(if l.kind.is_empty() { l.process } else { l.kind }),
                    )
                })
                .collect(),
        );
    }
    if client == "local" {
        o.vaults = cfg
            .vaults
            .iter()
            .map(|v| {
                let st = crate::sync::load_state(&v.path);
                (
                    v.name.clone(),
                    st.last_sync,
                    st.last_error,
                    crate::sync::conflicts::list(&v.path).len(),
                )
            })
            .collect();
    }
    o
}

/// `GET /api/overview`
pub fn serve(req: Request, own_token: Option<&str>, password: Option<String>) -> Result<()> {
    let Some(client) = crate::build::requester(own_token, password.as_deref()) else {
        return req
            .respond(Response::from_string("only for paired devices\n").with_status_code(403))
            .map_err(Into::into);
    };
    req.respond(Response::from_string(serde_json::to_string(&local(
        &client,
    ))?))
    .map_err(Into::into)
}

/// This device and every paired device.
pub fn collect() -> Vec<Overview> {
    let cfg = Config::load().unwrap_or_default();
    let mut all = vec![local("local")];
    let fetched: Vec<Overview> = std::thread::scope(|s| {
        let cfg = &cfg;
        let hs: Vec<_> = cfg
            .peers
            .iter()
            .map(|p| {
                s.spawn(move || {
                    let fail = |e: String| Overview {
                        name: p.name.clone(),
                        error: Some(e),
                        ..Default::default()
                    };
                    if p.addr.is_empty() {
                        return fail("offline".into());
                    }
                    match crate::server::http(
                        "GET",
                        &crate::peers::endpoint(cfg, Some(p)),
                        "/api/overview",
                        None,
                        Duration::from_secs(4),
                    ) {
                        Ok((200, body)) => {
                            serde_json::from_str(&body).unwrap_or_else(|e| fail(e.to_string()))
                        }
                        Ok((404, _)) => {
                            // Older devcmd: at least the load.
                            match crate::server::fetch_info(&crate::peers::endpoint(cfg, Some(p))) {
                                Ok(i) => Overview {
                                    name: p.name.clone(),
                                    version: i.version,
                                    stats: i.stats,
                                    error: Some("update devcmd there for more".into()),
                                    ..Default::default()
                                },
                                Err(_) => fail("older devcmd".into()),
                            }
                        }
                        Ok((s, b)) => fail(format!("HTTP {s}: {}", b.trim())),
                        Err(_) => fail("offline".into()),
                    }
                })
            })
            .collect();
        hs.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    all.extend(fetched);
    all
}

fn bar(share: f64, width: usize) -> String {
    let filled = ((share.clamp(0.0, 1.0)) * width as f64).round() as usize;
    let color = if share > 0.85 {
        "31"
    } else if share > 0.6 {
        "33"
    } else {
        "32"
    };
    format!(
        "\x1b[{color}m{}\x1b[2m{}\x1b[0m",
        "█".repeat(filled),
        "░".repeat(width - filled)
    )
}

pub fn render(list: &[Overview]) -> String {
    let mut out = String::new();
    for o in list {
        let mut head = format!("\x1b[1m{}\x1b[0m", o.name);
        if !o.platform.is_empty() {
            head.push_str(&format!(
                "  \x1b[2m{} · devcmd {}\x1b[0m",
                o.platform, o.version
            ));
        }
        if let Some(e) = &o.error {
            head.push_str(&format!("  \x1b[33m{e}\x1b[0m"));
        }
        out.push_str(&head);
        out.push('\n');
        if let Some(st) = &o.stats {
            let mem = if st.mem_total > 0 {
                st.mem_used() as f64 / st.mem_total as f64
            } else {
                0.0
            };
            let disk = if st.disk_total > 0 {
                1.0 - st.disk_free as f64 / st.disk_total as f64
            } else {
                0.0
            };
            let power = match (st.battery, st.on_battery) {
                (Some(b), true) => format!("  🔋 {b}% on battery"),
                (Some(b), false) => format!("  ⚡ {b}%"),
                _ => String::new(),
            };
            out.push_str(&format!(
                "  CPU  {} {:>4.0}% ×{}   MEM {} {}   DISK {} {} free{power}\n",
                bar(st.cpu_share(), 12),
                st.cpu_share() * 100.0,
                st.cpus,
                bar(mem, 10),
                human_bytes(st.mem_used()),
                bar(disk, 10),
                human_bytes(st.disk_free)
            ));
            if st.jobs > 0 {
                out.push_str(&format!(
                    "  \x1b[33m⚙ {} build job(s) running for other devices\x1b[0m\n",
                    st.jobs
                ));
            }
        }
        if !o.history.is_empty() {
            out.push_str(&format!(
                "  \x1b[2mCPU last hour\x1b[0m {}\n",
                crate::health::sparkline(&o.history, 60)
            ));
        }
        for w in &o.warnings {
            out.push_str(&format!(
                "  \x1b[33m▲ {}\x1b[0m \x1b[2m– {}\x1b[0m\n",
                w.message, w.hint
            ));
        }
        if let Some(c) = &o.containers {
            let running: Vec<&String> = c
                .iter()
                .filter(|(_, s)| s == "running")
                .map(|(n, _)| n)
                .collect();
            if !c.is_empty() {
                let names = running
                    .iter()
                    .take(6)
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                out.push_str(&format!(
                    "  🐳 {}/{} running  \x1b[2m{names}{}\x1b[0m\n",
                    running.len(),
                    c.len(),
                    if running.len() > 6 { ", …" } else { "" }
                ));
            }
        }
        if let Some(d) = &o.dev_servers
            && !d.is_empty()
        {
            out.push_str(&format!(
                "  📡 {}\n",
                d.iter()
                    .map(|(p, w)| format!(":{p} {w}"))
                    .collect::<Vec<_>>()
                    .join("  ")
            ));
        }
        for (name, last, err, conflicts) in &o.vaults {
            let when = last.map(|t| {
                let (d, h) = crate::util::local_datetime(t);
                format!("synced {d} {h}")
            });
            let state = match (err, conflicts) {
                (Some(e), _) => format!("\x1b[31m✗ {e}\x1b[0m"),
                (None, n) if *n > 0 => format!("\x1b[33m▲ {n} conflict(s)\x1b[0m"),
                _ => format!(
                    "\x1b[32m●\x1b[0m \x1b[2m{}\x1b[0m",
                    when.unwrap_or_else(|| "never synced".into())
                ),
            };
            out.push_str(&format!("  📝 {name}  {state}\n"));
        }
        out.push('\n');
    }
    out
}

const PAGE: &str = r##"<!doctype html><html><head><meta charset="utf-8"><title>devcmd dashboard</title>
<meta name="viewport" content="width=device-width,initial-scale=1">
<style>
body{font:14px/1.45 system-ui,sans-serif;margin:0;background:#f6f5f2;color:#222}
header{padding:14px 22px;background:#1f2430;color:#fff;font-weight:600}
main{display:grid;grid-template-columns:repeat(auto-fill,minmax(330px,1fr));gap:16px;padding:20px}
.card{background:#fff;border-radius:10px;padding:14px 16px;box-shadow:0 1px 3px #0002}
h2{margin:0 0 2px;font-size:17px} .sub{color:#777;font-size:12px;margin-bottom:10px}
.row{display:flex;align-items:center;gap:8px;margin:4px 0} .row b{width:44px;font-weight:500;color:#555}
.bar{flex:1;height:8px;background:#e7e5e0;border-radius:4px;overflow:hidden}.bar i{display:block;height:100%}
.v{width:110px;text-align:right;font-variant-numeric:tabular-nums;color:#444;font-size:12px}
ul{margin:6px 0 0;padding-left:18px} .err{color:#b3261e} .warn{color:#a15c00} .ok{color:#2e7d32}
</style></head><body><header>devcmd · all devices <span id="t" style="float:right;font-weight:400;opacity:.7"></span></header><main id="m"></main>
<script>
const hb=b=>{const u=['B','KB','MB','GB','TB'];let i=0;while(b>=1000&&i<4){b/=1000;i++}return b.toFixed(i?1:0)+' '+u[i]};
const bar=(s,l,v)=>{s=Math.max(0,Math.min(1,s));const c=s>.85?'#d33':s>.6?'#e9a23b':'#3a9d5d';return `<div class="row"><b>${l}</b><div class="bar"><i style="width:${s*100}%;background:${c}"></i></div><span class="v">${v}</span></div>`};
const esc=s=>String(s).replace(/[&<>"]/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]));
async function load(){try{const r=await fetch('data.json');const d=await r.json();document.getElementById('m').innerHTML=d.map(o=>{let h=`<div class="card"><h2>${esc(o.name)}</h2><div class="sub">${esc(o.platform||'')} ${o.version?'· devcmd '+esc(o.version):''} ${o.error?'<span class="warn">'+esc(o.error)+'</span>':''}</div>`;const s=o.stats;if(s){const cpu=s.cpu!=null?s.cpu:(s.cpus?Math.min(1,s.load/s.cpus):0);h+=bar(cpu,'CPU',Math.round(cpu*100)+'% ×'+s.cpus);if(s.mem_total)h+=bar((s.mem_total-s.mem_available)/s.mem_total,'MEM',hb(s.mem_total-s.mem_available)+' / '+hb(s.mem_total));if(s.disk_total)h+=bar(1-s.disk_free/s.disk_total,'DISK',hb(s.disk_free)+' free');if(s.battery!=null)h+=`<div class="row">${s.on_battery?'🔋':'⚡'} ${s.battery}%${s.on_battery?' on battery':''}</div>`;if(s.jobs)h+=`<div class="row warn">⚙ ${s.jobs} build job(s) for other devices</div>`}
if(o.history&&o.history.length>1){const W=300,H=36,n=o.history.length;const pts=o.history.map((p,i)=>`${(i/(n-1)*W).toFixed(1)},${(H-p.cpu*H).toFixed(1)}`).join(' ');h+=`<div class="row"><b>1 h</b><svg viewBox="0 0 ${W} ${H}" preserveAspectRatio="none" style="flex:1;height:36px"><polyline points="0,${H} ${pts} ${W},${H}" fill="#3a9d5d22" stroke="#3a9d5d" stroke-width="1.5"/></svg></div>`}
for(const w of o.warnings||[])h+=`<div class="row warn">▲ ${esc(w.message)} <small>– ${esc(w.hint)}</small></div>`;
if(o.containers&&o.containers.length){const run=o.containers.filter(c=>c[1]=='running');h+=`<div class="row">🐳 ${run.length}/${o.containers.length} containers running</div><ul>`+o.containers.map(c=>`<li class="${c[1]=='running'?'ok':''}">${esc(c[0])} <small>${esc(c[1])}</small></li>`).join('')+'</ul>'}
if(o.dev_servers&&o.dev_servers.length)h+=`<div class="row">📡 dev servers</div><ul>`+o.dev_servers.map(p=>`<li>:${p[0]} ${esc(p[1])}</li>`).join('')+'</ul>';
for(const v of o.vaults||[])h+=`<div class="row">📝 ${esc(v[0])} ${v[2]?'<span class="err">✗ '+esc(v[2])+'</span>':v[3]?'<span class="warn">▲ '+v[3]+' conflict(s)</span>':'<span class="ok">● '+(v[1]?new Date(v[1]*1000).toLocaleString():'never synced')+'</span>'}</div>`;
return h+'</div>'}).join('');document.getElementById('t').textContent=new Date().toLocaleTimeString()}catch(e){document.getElementById('t').textContent='offline'}}
load();setInterval(load,3000);
</script></body></html>"##;

pub fn run(web: bool, watch: bool) -> Result<()> {
    if web {
        let server = tiny_http::Server::http("127.0.0.1:0").map_err(|e| anyhow::anyhow!("{e}"))?;
        let port = server.server_addr().to_ip().map(|a| a.port()).unwrap_or(0);
        let url = format!("http://127.0.0.1:{port}/");
        println!(
            "\x1b[32m●\x1b[0m dashboard: \x1b[1m{url}\x1b[0m \x1b[2m(only on this device; Ctrl-C ends it)\x1b[0m"
        );
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let _ = std::process::Command::new(opener)
            .arg(&url)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        for mut req in server.incoming_requests() {
            let mut sink = Vec::new();
            let _ = req.as_reader().take(1024).read_to_end(&mut sink);
            let url = req.url().to_string();
            let resp = if url.starts_with("/data.json") {
                Response::from_string(serde_json::to_string(&collect()).unwrap_or_default())
                    .with_header(
                        tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap(),
                    )
            } else {
                Response::from_string(PAGE).with_header(
                    tiny_http::Header::from_bytes("Content-Type", "text/html; charset=utf-8")
                        .unwrap(),
                )
            };
            let _ = req.respond(resp);
        }
        return Ok(());
    }
    loop {
        let text = render(&collect());
        if watch {
            print!("\x1b[2J\x1b[H");
        }
        print!("{text}");
        if !watch {
            return Ok(());
        }
        let (d, h) = crate::util::local_datetime(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
        );
        println!("\x1b[2m{d} {h} – refreshes every 3 s, Ctrl-C ends\x1b[0m");
        std::thread::sleep(Duration::from_secs(3));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn renders() {
        let o = super::Overview {
            name: "mac".into(),
            containers: Some(vec![("db".into(), "running".into())]),
            dev_servers: Some(vec![(5173, "Vite".into())]),
            ..Default::default()
        };
        let t = super::render(&[o]);
        assert!(t.contains("mac") && t.contains("1/1 running") && t.contains(":5173 Vite"));
    }
}

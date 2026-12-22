//! Synthetic load against a running voice-hub server (any implementation of
//! the protocol). Scenarios model production traffic; results go to JSON and
//! `report` compares runs.
//!
//!     printf %s "$PASS" | loadtest run --target http://127.0.0.1:8080 \
//!         --password-stdin --scenario office --duration 60 --server-pid 1234 \
//!         --label rust --out rust-office.json
//!     loadtest report go-office.json rust-office.json
//!
//! Scenarios:
//!   office   3 rooms (6/4/2 voice + lurkers), rotating speaker, DTX, mute,
//!            chat, state toggles, presence watchers
//!   screen[:MBPS]  8 voice peers, one VP9 L1T3 60 fps screen share (default
//!            12 Mbit/s, the client's 1440p60 cap) + system audio watched by
//!            everyone (one viewer capped to T1)
//!   churn    16 steady voice peers + 4 peers reconnecting (same clientId)
//!   scale:N  N voice peers in one room, all speaking (worst-case fan-out)
//!   rooms:N[:S[:M]]  3 rooms × N voice peers; S speakers per room at a time
//!            (default 1, rotating every 4 s) among the unmuted, the rest send
//!            DTX; M peers per room are self-muted (DTX too, like a muted mic)
//!   storm:N  N voice peers rejoin at once every 5 s (what a redeploy or a
//!            network blip does to everyone)
//!   turn:N   N TURN allocations, each echoing 50 pps of voice-sized packets
//!            through its relay
//!   web:N    N visitors at once load the page every 5 s: HTML, its assets,
//!            /api/config, /api/version, the default denoiser. Above N = 12 the
//!            per-IP API limit starts to reject them
//!   smoke    4 peers speaking; exits non-zero when nothing flows

use std::io::Read;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use voice_hub::loadclient::{self, ClientPeer, PeerOpts, Stats, Target};

struct Args {
    target: String,
    password: String,
    scenario: String,
    duration: Duration,
    server_pid: Option<u32>,
    label: String,
    out: Option<String>,
    local_ip: std::net::IpAddr,
    warmup: Duration,
}

fn usage() -> ! {
    eprintln!(
        "usage: loadtest run --target URL (--password P | --password-stdin) --scenario NAME [--duration SECS] [--server-pid PID] [--label L] [--out FILE] [--warmup SECS]\n       loadtest report A.json B.json [...]"
    );
    std::process::exit(2);
}

fn parse_args(mut it: impl Iterator<Item = String>) -> Args {
    let mut a = Args {
        target: "http://127.0.0.1:8080".into(),
        password: String::new(),
        scenario: "smoke".into(),
        duration: Duration::from_secs(30),
        server_pid: None,
        label: "server".into(),
        out: None,
        local_ip: "127.0.0.1".parse().unwrap(),
        warmup: Duration::ZERO,
    };
    while let Some(flag) = it.next() {
        let mut val = || it.next().unwrap_or_else(|| usage());
        match flag.as_str() {
            "--target" => a.target = val(),
            "--password" => a.password = val(),
            "--password-stdin" => {
                let mut s = String::new();
                std::io::stdin().read_to_string(&mut s).expect("read stdin");
                a.password = s.trim_end_matches(['\r', '\n']).to_string();
            }
            "--scenario" => a.scenario = val(),
            "--duration" => a.duration = Duration::from_secs(val().parse().unwrap_or_else(|_| usage())),
            "--server-pid" => a.server_pid = Some(val().parse().unwrap_or_else(|_| usage())),
            "--label" => a.label = val(),
            "--out" => a.out = Some(val()),
            "--local-ip" => a.local_ip = val().parse().unwrap_or_else(|_| usage()),
            "--warmup" => a.warmup = Duration::from_secs(val().parse().unwrap_or_else(|_| usage())),
            _ => usage(),
        }
    }
    if a.password.is_empty() {
        usage();
    }
    a
}

// --- Server resource sampling (/proc) ---

#[derive(Default, Clone, Serialize, Deserialize)]
struct ServerSample {
    t: f64,
    cpu_pct: f64,
    rss_mb: f64,
    threads: u64,
}

fn proc_read(pid: u32) -> Option<(u64, u64, u64)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &stat[stat.rfind(')')? + 2..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    let ticks = f.get(11)?.parse::<u64>().ok()? + f.get(12)?.parse::<u64>().ok()?;
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let field = |name: &str| {
        status.lines().find(|l| l.starts_with(name)).and_then(|l| l.split_whitespace().nth(1)).and_then(|v| v.parse::<u64>().ok())
    };
    Some((ticks, field("VmRSS:")?, field("Threads:")?))
}

async fn sample_server(pid: u32, start: Instant, cancel: CancellationToken) -> Vec<ServerSample> {
    // Linux USER_HZ is 100 on every platform we run on.
    const HZ: f64 = 100.0;
    let mut out = Vec::new();
    let mut prev = proc_read(pid);
    let mut prev_t = Instant::now();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.tick().await;
    loop {
        tokio::select! {
            _ = cancel.cancelled() => return out,
            _ = tick.tick() => {}
        }
        let Some(cur) = proc_read(pid) else { return out };
        let dt = prev_t.elapsed().as_secs_f64();
        if let Some(p) = prev {
            out.push(ServerSample {
                t: start.elapsed().as_secs_f64(),
                cpu_pct: (cur.0 - p.0) as f64 / HZ / dt * 100.0,
                rss_mb: cur.1 as f64 / 1024.0,
                threads: cur.2,
            });
        }
        prev = Some(cur);
        prev_t = Instant::now();
    }
}

// --- Results ---

#[derive(Default, Serialize, Deserialize, Clone)]
struct Dist {
    count: u64,
    p50: f64,
    p95: f64,
    p99: f64,
    max: f64,
}

fn dist_ms(mut v: Vec<u32>) -> Dist {
    if v.is_empty() {
        return Dist::default();
    }
    v.sort_unstable();
    let q = |p: f64| v[((v.len() - 1) as f64 * p).round() as usize] as f64 / 1000.0;
    Dist { count: v.len() as u64, p50: q(0.5), p95: q(0.95), p99: q(0.99), max: *v.last().unwrap() as f64 / 1000.0 }
}

#[derive(Default, Serialize, Deserialize, Clone)]
struct Media {
    packets: u64,
    lost: u64,
    loss_pct: f64,
    pps: f64,
    latency_ms: Dist,
}

#[derive(Default, Serialize, Deserialize, Clone)]
struct ServerStats {
    cpu_avg_pct: f64,
    cpu_p95_pct: f64,
    rss_avg_mb: f64,
    rss_max_mb: f64,
    threads_max: u64,
    samples: Vec<ServerSample>,
}

#[derive(Default, Serialize, Deserialize, Clone)]
struct Report {
    label: String,
    scenario: String,
    duration_s: f64,
    peers: u64,
    connected: u64,
    connect_errors: u64,
    disconnects: u64,
    signaling_errors: u64,
    ws_messages_in: u64,
    presence_events: u64,
    audio: Media,
    video: Media,
    video_frames: u64,
    chat_latency_ms: Dist,
    welcome_ms: Dist,
    connected_ms: Dist,
    login_ms: f64,
    /// Whole page load, `web` only.
    page_ms: Dist,
    first_media_ms: Dist,
    server: ServerStats,
}

fn media(accs: Vec<loadclient::StreamAcc>, lat: Vec<u32>, secs: f64) -> Media {
    let packets: u64 = accs.iter().map(|a| a.count).sum();
    let lost: u64 = accs.iter().map(|a| a.lost()).sum();
    Media {
        packets,
        lost,
        loss_pct: if packets + lost == 0 { 0.0 } else { lost as f64 * 100.0 / (packets + lost) as f64 },
        pps: packets as f64 / secs,
        latency_ms: dist_ms(lat),
    }
}

// --- Scenario plumbing ---

struct Run {
    target: Arc<Target>,
    peers: tokio::sync::Mutex<Vec<Arc<ClientPeer>>>,
    finished: std::sync::Mutex<Vec<Arc<Stats>>>,
    connect_errors: AtomicU64,
    presence_events: Arc<AtomicU64>,
    page_us: std::sync::Mutex<Vec<u32>>,
    /// Tasks that release server resources after `cancel`.
    cleanup: std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>,
    cancel: CancellationToken,
    started: Instant,
}

impl Run {
    async fn join(
        &self,
        idx: u32,
        room: &str,
        chat_only: bool,
        watch: bool,
        layer: u8,
        client_id: Option<String>,
    ) -> Option<Arc<ClientPeer>> {
        let opts = PeerOpts {
            display_name: format!("p{idx}"),
            client_id: client_id.unwrap_or_else(|| format!("lt-{idx}")),
            chat_only,
            room: room.into(),
            watch_screens: watch,
            temporal_layer: layer,
        };
        match ClientPeer::connect(self.target.clone(), idx, opts, Arc::new(Stats::default())).await {
            Ok(p) => {
                self.peers.lock().await.push(p.clone());
                Some(p)
            }
            Err(e) => {
                eprintln!("peer {idx}: {e}");
                self.connect_errors.fetch_add(1, Ordering::Relaxed);
                None
            }
        }
    }

    /// Closes a peer but keeps its measurements.
    async fn leave(&self, p: &Arc<ClientPeer>) {
        p.close();
        let mut peers = self.peers.lock().await;
        peers.retain(|q| !Arc::ptr_eq(q, p));
        self.finished.lock().unwrap().push(p.stats.clone());
    }

    fn watch_presence(&self, n: usize) {
        for _ in 0..n {
            let (t, ev, c) = (self.target.clone(), self.presence_events.clone(), self.cancel.clone());
            tokio::spawn(async move {
                let _ = loadclient::presence_watch(t, ev, c).await;
            });
        }
    }
}

/// Drives 20 ms audio ticks: a full frame while `speaking(peer, tick)`, else
/// DTX (one packet per 400 ms, phase spread across peers like real clients).
/// A muted browser mic sends DTX too.
fn audio_driver(run: Arc<Run>, speaking: impl Fn(&ClientPeer, u64) -> bool + Send + 'static) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(20));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Burst);
        let mut n: u64 = 0;
        loop {
            tokio::select! {
                _ = run.cancel.cancelled() => return,
                _ = tick.tick() => {}
            }
            n += 1;
            let peers = run.peers.lock().await.clone();
            for p in &peers {
                let full = !p.is_muted() && speaking(p, n);
                if full || (n + u64::from(p.idx)).is_multiple_of(20) {
                    p.send_audio(full, (n * 960) as u32);
                }
            }
        }
    });
}

async fn office(run: Arc<Run>) {
    let rooms = [("room1", 6, 2), ("room2", 4, 1), ("room3", 2, 0)];
    run.watch_presence(4);
    let mut idx = 0;
    for (room, voice, lurkers) in rooms {
        for i in 0..voice {
            let peer = run.join(idx, room, false, false, 2, None).await;
            if let Some(p) = peer
                && voice > 2
                && i == voice - 1
            {
                p.set_state(true);
            }
            idx += 1;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        for _ in 0..lurkers {
            run.join(idx, room, true, false, 2, None).await;
            idx += 1;
        }
    }
    // Room membership by index: rotating speaker per room every 4 s; the
    // last voice peer in each room stays muted.
    let layout: Vec<(u32, u32)> = vec![(0, 6), (8, 4), (13, 2)];
    audio_driver(run.clone(), move |p, n| {
        let Some(&(base, count)) = layout.iter().find(|(b, c)| p.idx >= *b && p.idx < b + c) else { return false };
        let live = if count > 2 { count - 1 } else { count };
        u64::from(p.idx - base) == (n / 200) % u64::from(live)
    });
    let r = run.clone();
    tokio::spawn(async move {
        let mut i: u64 = 0;
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                _ = r.cancel.cancelled() => return,
                _ = tick.tick() => {}
            }
            i += 1;
            let peers = r.peers.lock().await.clone();
            if peers.is_empty() {
                continue;
            }
            if i.is_multiple_of(3) {
                peers[(i as usize * 7) % peers.len()].chat("synthetic chat line, about forty bytes");
            }
            if i.is_multiple_of(7) {
                peers[(i as usize * 5) % peers.len()].set_state(i.is_multiple_of(14));
            }
        }
    });
}

async fn screen(run: Arc<Run>, mbps: f64) {
    run.watch_presence(2);
    for i in 0..8 {
        run.join(i, "room1", false, i != 0, if i == 7 { 1 } else { 2 }, None).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    audio_driver(run.clone(), |p, n| p.idx == ((n / 200) % 8) as u32);
    tokio::time::sleep(Duration::from_secs(2)).await;
    let Some(publisher) = run.peers.lock().await.first().cloned() else { return };
    if publisher.start_screen(true).await.is_err() {
        return;
    }
    let r = run.clone();
    tokio::spawn(async move {
        const FPS: u32 = 60;
        let frame_bytes = (mbps * 1e6 / 8.0) as usize / FPS as usize;
        let mut tick = tokio::time::interval(Duration::from_secs(1) / FPS);
        let (mut frame, mut seq, mut aseq) = (0u32, 5000u64, 7000u64);
        let mut audio_tick = 0u32;
        loop {
            tokio::select! {
                _ = r.cancel.cancelled() => return,
                _ = tick.tick() => {}
            }
            if publisher.send_screen_frame(FPS, frame, frame_bytes, &mut seq) {
                frame += 1;
            }
            // System audio at 50 pps rides along.
            let due = frame * 50 / FPS;
            while audio_tick < due {
                publisher.send_screen_audio(aseq, audio_tick * 960);
                aseq += 1;
                audio_tick += 1;
            }
        }
    });
}

async fn churn(run: Arc<Run>) {
    for i in 0..16 {
        run.join(i, "room1", false, false, 2, None).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    audio_driver(run.clone(), |p, n| p.idx == ((n / 150) % 16) as u32 || p.idx == ((n / 150 + 8) % 16) as u32);
    let r = run.clone();
    tokio::spawn(async move {
        let mut gen_ = 0u32;
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                _ = r.cancel.cancelled() => return,
                _ = tick.tick() => {}
            }
            let slot = gen_ % 4;
            let old = r.peers.lock().await.iter().find(|p| p.idx >= 100 && (p.idx - 100) % 4 == slot).cloned();
            // Every other reconnect overlaps the old session (eviction path).
            if let Some(old) = &old
                && gen_.is_multiple_of(2)
            {
                r.leave(old).await;
            }
            r.join(100 + gen_ * 4 + slot, "room1", false, false, 2, Some(format!("churn-{slot}"))).await;
            if let Some(old) = &old
                && gen_ % 2 == 1
            {
                r.leave(old).await;
            }
            gen_ += 1;
        }
    });
}

async fn scale(run: Arc<Run>, n: u32) {
    for i in 0..n {
        run.join(i, "room1", false, false, 2, None).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    audio_driver(run.clone(), |_, _| true);
}

async fn storm(run: Arc<Run>, n: u32) {
    async fn join_all(run: &Run, n: u32) {
        futures_util::future::join_all((0..n).map(|i| run.join(i, "room1", false, false, 2, None))).await;
    }
    join_all(&run, n).await;
    audio_driver(run.clone(), |p, t| u64::from(p.idx) == (t / 200) % 4);
    let r = run.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = r.cancel.cancelled() => return,
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            }
            let peers = r.peers.lock().await.clone();
            for p in &peers {
                r.leave(p).await;
            }
            join_all(&r, n).await;
        }
    });
}

/// Relays through the server's TURN to an echo socket of ours and back.
async fn turn(run: Arc<Run>, n: u32) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use webrtc_util::Conn;

    let config: serde_json::Value = serde_json::from_slice(&run.target.get("/api/config", "identity").await?)?;
    let ice = &config["iceServers"][1];
    let url = ice["urls"][0].as_str().unwrap_or("").trim_start_matches("turn:").split('?').next().unwrap_or("").to_string();
    let local = run.target.local_ip;
    let echo = tokio::net::UdpSocket::bind((local, 0)).await?;
    let echo_addr = echo.local_addr()?;
    tokio::spawn(async move {
        let mut buf = [0u8; 2048];
        while let Ok((len, src)) = echo.recv_from(&mut buf).await {
            let _ = echo.send_to(&buf[..len], src).await;
        }
    });
    let stats = Arc::new(Stats::default());
    run.finished.lock().unwrap().push(stats.clone());
    for i in 0..n {
        let started = Instant::now();
        let client = turn::client::Client::new(turn::client::ClientConfig {
            stun_serv_addr: url.clone(),
            turn_serv_addr: url.clone(),
            username: ice["username"].as_str().unwrap_or("").into(),
            password: ice["credential"].as_str().unwrap_or("").into(),
            realm: String::new(),
            software: String::new(),
            rto_in_ms: 0,
            conn: Arc::new(tokio::net::UdpSocket::bind((local, 0)).await?),
            vnet: None,
        })
        .await?;
        client.listen().await?;
        let relay = Arc::new(client.allocate().await?);
        stats.samples.lock().unwrap().connected_us.push(started.elapsed().as_micros() as u32);
        let (tx, st, cancel) = (relay.clone(), stats.clone(), run.cancel.clone());
        let receiver = tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    r = relay.recv_from(&mut buf) => match r {
                        Ok((len, _)) => st.on_echo(i, &buf[..len]),
                        Err(_) => break,
                    }
                }
            }
            // Frees the server's relay port; dropping would leave it allocated.
            let _ = relay.close().await;
            let _ = client.close().await;
        });
        run.cleanup.lock().unwrap().push(receiver);
        let cancel = run.cancel.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(20));
            let mut seq = 0;
            while !cancel.is_cancelled() {
                tick.tick().await;
                let _ = tx.send_to(&loadclient::probe_packet(i, seq, 130), echo_addr).await;
                seq += 1;
            }
        });
    }
    Ok(())
}

async fn web(run: Arc<Run>, n: u32) {
    async fn visit(t: &Target) -> std::io::Result<()> {
        let html = String::from_utf8_lossy(&t.get("/", "identity").await?).into_owned();
        let assets = |s: &str, ext: &str| -> Vec<String> {
            s.match_indices("/assets/")
                .filter_map(|(i, _)| s[i..].split(['"', '`', '\'']).next())
                .filter(|p| p.ends_with(ext))
                .map(str::to_string)
                .collect()
        };
        let links = assets(&html, "");
        let linked = futures_util::future::try_join_all(links.iter().map(|p| t.get(p, "identity")));
        // index.html preloads the config.
        let (linked, _) = tokio::try_join!(linked, t.get("/api/config", "identity"))?;
        let wasm = linked.iter().flat_map(|b| assets(&String::from_utf8_lossy(b), ".wasm")).find(|p| p.contains("rnnoise"));
        let wasm = wasm.ok_or_else(|| std::io::Error::other("no denoiser in the bundle"))?;
        tokio::try_join!(t.get(&wasm, "br"), t.get("/api/version", "identity"))?;
        Ok(())
    }
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        while !run.cancel.is_cancelled() {
            tick.tick().await;
            futures_util::future::join_all((0..n).map(|_| async {
                let started = Instant::now();
                match visit(&run.target).await {
                    Ok(()) => run.page_us.lock().unwrap().push(started.elapsed().as_micros() as u32),
                    Err(e) => {
                        eprintln!("web: {e}");
                        run.connect_errors.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }))
            .await;
        }
    });
}

async fn rooms(run: Arc<Run>, n: u32, speakers: u32, muted: u32) {
    run.watch_presence(2);
    // The last `muted` peers of each room are self-muted.
    let live = n - muted;
    for room in 0..3 {
        for i in 0..n {
            if let Some(p) = run.join(room * n + i, &format!("room{}", room + 1), false, false, 2, None).await
                && i >= live
            {
                p.set_state(true);
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }
    audio_driver(run.clone(), move |p, t| {
        let local = (p.idx % n) as u64;
        let first = (t / 200) % u64::from(live);
        (local + u64::from(live) - first) % u64::from(live) < u64::from(speakers)
    });
}

#[tokio::main]
async fn main() {
    let mut argv = std::env::args().skip(1);
    match argv.next().as_deref() {
        Some("run") => run_cmd(parse_args(argv)).await,
        Some("report") => report_cmd(argv.collect()),
        _ => usage(),
    }
}

async fn run_cmd(a: Args) {
    let url = a.target.trim_start_matches("http://");
    let (host, port) =
        url.split_once(':').map(|(h, p)| (h.to_string(), p.trim_end_matches('/').parse().unwrap_or(80))).unwrap_or((url.to_string(), 80));
    let login_started = Instant::now();
    let cookie = loadclient::login(&host, port, &a.password).await.unwrap_or_else(|e| {
        eprintln!("login: {e}");
        std::process::exit(1);
    });
    let login_ms = login_started.elapsed().as_secs_f64() * 1000.0;
    let run = Arc::new(Run {
        target: Arc::new(Target { host, port, cookie, local_ip: a.local_ip }),
        peers: tokio::sync::Mutex::new(Vec::new()),
        finished: std::sync::Mutex::new(Vec::new()),
        connect_errors: AtomicU64::new(0),
        presence_events: Arc::new(AtomicU64::new(0)),
        page_us: std::sync::Mutex::default(),
        cleanup: std::sync::Mutex::default(),
        cancel: CancellationToken::new(),
        started: Instant::now(),
    });
    let sampler = a.server_pid.map(|pid| tokio::spawn(sample_server(pid, run.started, run.cancel.clone())));

    let (scenario, peers_planned) = match a.scenario.as_str() {
        "office" => {
            office(run.clone()).await;
            ("office", 15)
        }
        s if s == "screen" || s.starts_with("screen:") => {
            let mbps = s.strip_prefix("screen:").map_or(12.0, |v| v.parse().unwrap_or_else(|_| usage()));
            screen(run.clone(), mbps).await;
            ("screen", 8)
        }
        "churn" => {
            churn(run.clone()).await;
            ("churn", 20)
        }
        "smoke" => {
            scale(run.clone(), 4).await;
            ("smoke", 4)
        }
        s if s.starts_with("storm:") => {
            let n: u32 = s[6..].parse().unwrap_or_else(|_| usage());
            storm(run.clone(), n).await;
            ("storm", n as u64)
        }
        s if s.starts_with("turn:") => {
            let n: u32 = s[5..].parse().unwrap_or_else(|_| usage());
            if let Err(e) = turn(run.clone(), n).await {
                eprintln!("turn: {e}");
                run.connect_errors.fetch_add(1, Ordering::Relaxed);
            }
            ("turn", 0)
        }
        s if s.starts_with("web:") => {
            let n: u32 = s[4..].parse().unwrap_or_else(|_| usage());
            web(run.clone(), n).await;
            ("web", 0)
        }
        s if s.starts_with("rooms:") => {
            let mut it = s[6..].split(':').map(|v| v.parse::<u32>().unwrap_or_else(|_| usage()));
            let n = it.next().filter(|&n| n > 0).unwrap_or_else(|| usage());
            let speakers = it.next().unwrap_or(1);
            let muted = it.next().unwrap_or(0);
            if speakers + muted > n {
                usage();
            }
            rooms(run.clone(), n, speakers, muted).await;
            ("rooms", 3 * n as u64)
        }
        s if s.starts_with("scale:") => {
            let n: u32 = s[6..].parse().unwrap_or_else(|_| usage());
            scale(run.clone(), n).await;
            ("scale", n as u64)
        }
        _ => usage(),
    };
    // Media stats then cover steady state only, not the join storm.
    if !a.warmup.is_zero() {
        tokio::time::sleep(a.warmup).await;
        let mut all: Vec<Arc<Stats>> = run.peers.lock().await.iter().map(|p| p.stats.clone()).collect();
        all.extend(run.finished.lock().unwrap().iter().cloned());
        for s in all {
            s.audio_rtp.lock().unwrap().clear();
            s.video.lock().unwrap().clear();
            let mut sm = s.samples.lock().unwrap();
            sm.audio_us.clear();
            sm.video_us.clear();
        }
    }
    let measure_from = Instant::now();
    let mut ticker = tokio::time::interval(Duration::from_secs(5));
    ticker.tick().await;
    while measure_from.elapsed() < a.duration {
        ticker.tick().await;
        let peers = run.peers.lock().await;
        let pkts: u64 = peers.iter().map(|p| p.stats.audio_rtp.lock().unwrap().values().map(|s| s.count).sum::<u64>()).sum();
        eprintln!("t={:.0}s peers={} audio_rx={pkts}", run.started.elapsed().as_secs_f64(), peers.len());
    }
    run.cancel.cancel();
    let cleanup = std::mem::take(&mut *run.cleanup.lock().unwrap());
    let _ = tokio::time::timeout(Duration::from_secs(5), futures_util::future::join_all(cleanup)).await;
    let samples = match sampler {
        Some(h) => h.await.unwrap_or_default(),
        None => Vec::new(),
    };

    let peers = run.peers.lock().await.clone();
    let connected = peers.iter().filter(|p| p.joined()).count() as u64;
    for p in &peers {
        p.close();
    }
    let mut all: Vec<Arc<Stats>> = peers.iter().map(|p| p.stats.clone()).collect();
    all.extend(run.finished.lock().unwrap().iter().cloned());
    let secs = run.started.elapsed().as_secs_f64();
    // Media counters restart after the warmup.
    let media_secs = if a.warmup.is_zero() { secs } else { measure_from.elapsed().as_secs_f64() };

    let mut audio_acc = Vec::new();
    let mut video_acc = Vec::new();
    let (mut a_lat, mut v_lat, mut chat) = (Vec::new(), Vec::new(), Vec::new());
    let (mut welcome, mut connected_us, mut first) = (Vec::new(), Vec::new(), Vec::new());
    let (mut frames, mut ws, mut disc, mut errs) = (0, 0, 0, 0);
    for s in &all {
        audio_acc.extend(s.audio_rtp.lock().unwrap().values().copied());
        video_acc.extend(s.video.lock().unwrap().values().copied());
        let mut sm = s.samples.lock().unwrap();
        a_lat.append(&mut sm.audio_us);
        v_lat.append(&mut sm.video_us);
        chat.append(&mut sm.chat_us);
        welcome.append(&mut sm.welcome_us);
        connected_us.append(&mut sm.connected_us);
        first.append(&mut sm.first_media_us);
        frames += s.video_frames.load(Ordering::Relaxed);
        ws += s.ws_in.load(Ordering::Relaxed);
        disc += s.disconnects.load(Ordering::Relaxed);
        errs += s.errors.load(Ordering::Relaxed);
    }
    // The first second still has the ramp (or the end of the warmup) in it.
    let steady: Vec<&ServerSample> =
        samples.iter().filter(|s| s.t > measure_from.duration_since(run.started).as_secs_f64() + 1.0).collect();
    let mut cpus: Vec<f64> = steady.iter().map(|s| s.cpu_pct).collect();
    cpus.sort_by(|x, y| x.partial_cmp(y).unwrap());
    let server = ServerStats {
        cpu_avg_pct: if cpus.is_empty() { 0.0 } else { cpus.iter().sum::<f64>() / cpus.len() as f64 },
        cpu_p95_pct: cpus.get(((cpus.len().max(1) - 1) as f64 * 0.95) as usize).copied().unwrap_or(0.0),
        rss_avg_mb: if steady.is_empty() { 0.0 } else { steady.iter().map(|s| s.rss_mb).sum::<f64>() / steady.len() as f64 },
        rss_max_mb: samples.iter().map(|s| s.rss_mb).fold(0.0, f64::max),
        threads_max: samples.iter().map(|s| s.threads).max().unwrap_or(0),
        samples,
    };
    let report = Report {
        label: a.label,
        scenario: if a.scenario.contains(':') { a.scenario.clone() } else { scenario.into() },
        duration_s: secs,
        peers: peers_planned,
        connected,
        connect_errors: run.connect_errors.load(Ordering::Relaxed),
        disconnects: disc,
        signaling_errors: errs,
        ws_messages_in: ws,
        presence_events: run.presence_events.load(Ordering::Relaxed),
        audio: media(audio_acc, a_lat, media_secs),
        video: media(video_acc, v_lat, media_secs),
        video_frames: frames,
        chat_latency_ms: dist_ms(chat),
        welcome_ms: dist_ms(welcome),
        connected_ms: dist_ms(connected_us),
        login_ms,
        page_ms: dist_ms(std::mem::take(&mut run.page_us.lock().unwrap())),
        first_media_ms: dist_ms(first),
        server,
    };
    let json = serde_json::to_string_pretty(&report).unwrap();
    match &a.out {
        Some(path) => std::fs::write(path, &json).expect("write report"),
        None => println!("{json}"),
    }
    eprintln!(
        "{} {}: audio {} pkts loss {:.3}% p50 {:.2}ms p99 {:.2}ms | video {} pkts loss {:.3}% | cpu {:.1}% rss {:.1}MB",
        report.label,
        report.scenario,
        report.audio.packets,
        report.audio.loss_pct,
        report.audio.latency_ms.p50,
        report.audio.latency_ms.p99,
        report.video.packets,
        report.video.loss_pct,
        report.server.cpu_avg_pct,
        report.server.rss_max_mb
    );
    if scenario == "smoke" && (connected < peers_planned || report.audio.packets == 0) {
        eprintln!("FAIL: connected {connected}/{peers_planned}, audio packets {}", report.audio.packets);
        std::process::exit(1);
    }
    std::process::exit(0);
}

fn report_cmd(files: Vec<String>) {
    if files.is_empty() {
        usage();
    }
    let reports: Vec<Report> =
        files.iter().map(|f| serde_json::from_str(&std::fs::read_to_string(f).expect("read report")).expect("parse report")).collect();
    let head: Vec<String> = reports.iter().map(|r| r.label.clone()).collect();
    println!("### {}\n", reports[0].scenario);
    println!("| metric | {} |", head.join(" | "));
    println!("|---|{}|", vec!["---:"; head.len()].join("|"));
    let row = |name: &str, f: &dyn Fn(&Report) -> String| {
        println!("| {name} | {} |", reports.iter().map(f).collect::<Vec<_>>().join(" | "));
    };
    row("peers connected", &|r| format!("{}/{}", r.connected, r.peers));
    row("login, ms", &|r| format!("{:.0}", r.login_ms));
    row("connect errors / disconnects", &|r| format!("{} / {}", r.connect_errors, r.disconnects));
    row("server CPU avg, %", &|r| format!("{:.1}", r.server.cpu_avg_pct));
    row("server CPU p95, %", &|r| format!("{:.1}", r.server.cpu_p95_pct));
    row("server RSS avg / max, MB", &|r| format!("{:.1} / {:.1}", r.server.rss_avg_mb, r.server.rss_max_mb));
    row("server threads max", &|r| r.server.threads_max.to_string());
    row("audio delivered, pps", &|r| format!("{:.0}", r.audio.pps));
    row("audio loss, %", &|r| format!("{:.3}", r.audio.loss_pct));
    row("audio latency p50 / p95 / p99, ms", &|r| {
        format!("{:.2} / {:.2} / {:.2}", r.audio.latency_ms.p50, r.audio.latency_ms.p95, r.audio.latency_ms.p99)
    });
    if reports.iter().any(|r| r.video.packets > 0) {
        row("video delivered, pps", &|r| format!("{:.0}", r.video.pps));
        row("video loss, %", &|r| format!("{:.3}", r.video.loss_pct));
        row("video latency p50 / p95 / p99, ms", &|r| {
            format!("{:.2} / {:.2} / {:.2}", r.video.latency_ms.p50, r.video.latency_ms.p95, r.video.latency_ms.p99)
        });
        row("video frames received", &|r| r.video_frames.to_string());
    }
    if reports.iter().any(|r| r.chat_latency_ms.count > 0) {
        row("chat latency p50 / p95, ms", &|r| format!("{:.2} / {:.2}", r.chat_latency_ms.p50, r.chat_latency_ms.p95));
    }
    row("hello→welcome p50 / p95, ms", &|r| format!("{:.2} / {:.2}", r.welcome_ms.p50, r.welcome_ms.p95));
    row("connect→audio up p50 / p95, ms", &|r| format!("{:.1} / {:.1}", r.connected_ms.p50, r.connected_ms.p95));
    if reports.iter().any(|r| r.page_ms.count > 0) {
        row("page load p50 / p95, ms", &|r| format!("{:.0} / {:.0}", r.page_ms.p50, r.page_ms.p95));
    }
    row("connect→first media p50 / p95, ms", &|r| format!("{:.0} / {:.0}", r.first_media_ms.p50, r.first_media_ms.p95));
    if reports.iter().any(|r| r.presence_events > 0) {
        row("presence events", &|r| r.presence_events.to_string());
    }
    println!();
}

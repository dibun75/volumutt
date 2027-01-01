//! Command-line front end and test rig for the engine.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use volumutt_engine::engine::{App, Engine, RouteSpec, sleep_offset};
use volumutt_engine::hal::{self, Aggregate, Device, IoProc, Tap};
use volumutt_engine::rt::{self, Snapshot};
use volumutt_engine::tone::{Checker, FoundCell, LEVEL, Tone};

mod rig;

type Res<T> = Result<T, Box<dyn std::error::Error>>;

const HELP: &str = "volumutt-engine, the Volumutt sound engine

  devices                     list outputs
  apps                        list apps known to macOS audio
  check                       test the audio recording permission
  run APP=VOLUME[@UID] ...    route apps until stopped. APP is a pid or bundle id, VOLUME is 0 to 100,
                              UID is an output from `devices` (left out: the Mac's default output)
      --vary SECONDS          test: change the volume every SECONDS between VOLUME and half of it
  tone --freq HZ [--out UID]  test: play a very quiet tone
      --seconds N             then stop playing but stay open
  soak --a UID --b UID --minutes N --log FILE [--source UID]
                              test 1: two tones to two outputs, checked sample by sample
  recover --unplug UID | --sleep   --rounds N
                              tests 2 and 3: does sound come back after a reconnect or a sleep?
  call --app BUNDLE --minutes N
                              test 4: carry a call app's sound and watch its delay
  kill --rounds N             test 5: kill the engine during playback
  mix                         test the app's logic with a very quiet tone: volume, mute, saved settings, letting go
  airplay --helper FILE --seconds N
                              test: the way to an AirPlay speaker, without a speaker and without sound";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--child") {
        stop_with_parent();
    }
    let r = match args.first().map(String::as_str) {
        Some("devices") => devices(),
        Some("apps") => apps(),
        Some("check") => check(),
        Some("run") => run(&args[1..]),
        Some("tone") => tone(&args[1..]),
        Some("verify") => verify(&args[1..]),
        Some("kill") => rig::kill(&args[1..]),
        Some("recover") => rig::recover(&args[1..]),
        Some("call") => rig::call(&args[1..]),
        Some("mix") => rig::mix(),
        Some("airplay") => rig::airplay(&args[1..]),
        Some("soak") => soak(&args[1..]),
        _ => {
            println!("{HELP}");
            return ExitCode::from(2);
        }
    };
    match r {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

// --- Small helpers ------------------------------------------------------------------------------------------------

fn opt<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

fn need<'a>(args: &'a [String], name: &str) -> Res<&'a str> {
    opt(args, name).ok_or_else(|| format!("{name} is missing").into())
}

/// Local wall-clock time, for lining a log up with what happened in the room.
fn clock() -> String {
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as libc::time_t;
    // SAFETY: `tm` is plain data that localtime_r fills.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm
    };
    format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec)
}

fn stop_with_parent() {
    // SAFETY: getppid has no preconditions.
    let parent = unsafe { libc::getppid() };
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_millis(500));
            if unsafe { libc::getppid() } != parent {
                std::process::exit(0);
            }
        }
    });
}

/// (CPU seconds used, memory footprint in bytes) of this process.
fn usage() -> (f64, u64) {
    // SAFETY: both calls fill plain structs of the size they expect.
    unsafe {
        let mut u: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut u);
        let secs = |t: libc::timeval| t.tv_sec as f64 + f64::from(t.tv_usec) / 1e6;
        let mut m: libc::rusage_info_v4 = std::mem::zeroed();
        libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V4, (&raw mut m).cast());
        (secs(u.ru_utime) + secs(u.ru_stime), m.ri_phys_footprint)
    }
}

/// A child of this same program that is killed when dropped.
struct Helper(Child);
impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn helper(args: &[String], out: Stdio) -> Res<Helper> {
    let me = std::env::current_exe()?;
    Ok(Helper(
        Command::new(me)
            .args(args)
            .arg("--child")
            .stdout(out)
            .stdin(Stdio::null())
            .spawn()?,
    ))
}

fn strings(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

/// Tone amplitude from decibels, at most -30 so a test can never be loud.
fn level(db: Option<&str>) -> Res<f64> {
    let db: f64 = db.unwrap_or("-60").parse()?;
    Ok(10f64.powf(db.min(-30.0) / 20.0))
}

fn find_device(uid: Option<&str>) -> Res<Device> {
    match uid {
        None => Ok(hal::default_output()?),
        Some(u) => hal::output_devices()
            .into_iter()
            .find(|d| d.uid == u)
            .ok_or_else(|| format!("no output {u}").into()),
    }
}

fn wait_for_process(pid: i32) -> Res<u32> {
    let end = Instant::now() + Duration::from_secs(15);
    while Instant::now() < end {
        if let Some(p) = hal::processes().iter().find(|p| p.pid == pid && p.playing) {
            return Ok(p.id);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(format!("process {pid} never started playing").into())
}

// --- Commands -----------------------------------------------------------------------------------------------------

fn devices() -> Res<ExitCode> {
    let default = hal::default_output().map(|d| d.id).unwrap_or(0);
    for d in hal::output_devices() {
        let mark = if d.id == default { "*" } else { " " };
        println!(
            "{mark} {}  [{}]  {} Hz, {} channels, {}",
            d.name, d.uid, d.rate, d.out_channels, d.transport
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn apps() -> Res<ExitCode> {
    for p in hal::processes() {
        println!(
            "{} {:>6}  {}",
            if p.playing { "playing" } else { "idle   " },
            p.pid,
            p.bundle
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// Listens to one process on one device and checks the tone it plays.
struct Listening {
    io: IoProc,
    _agg: Aggregate,
    found: Arc<FoundCell>,
    position: Arc<Snapshot>,
}

fn listen(tap: Tap, on: &Device, freq: f64, level: f64) -> Res<Listening> {
    let agg = Aggregate::new(on, tap)?;
    let rate = agg.rate()?;
    let found = Arc::new(FoundCell::default());
    let position = Arc::new(Snapshot::default());
    let (f2, p2) = (found.clone(), position.clone());
    let mut c = Checker::new(freq, rate, level, rate as u64);
    let io = IoProc::new(agg.id, move |io| {
        io.outputs().for_each(|o| o.data.fill(0.0));
        let (input, ch) = io.tap_input();
        c.feed(input.chunks_exact(ch).map(|f| f[0]));
        p2.store(
            io.in_time + input.len() as f64 / ch as f64 / 2.0 / rate,
            c.found.source_position,
        );
        f2.store(&c.found);
    })?;
    io.start()?;
    Ok(Listening {
        io,
        _agg: agg,
        found,
        position,
    })
}

fn check() -> Res<ExitCode> {
    let ok = has_permission()?;
    if ok {
        println!("permission ok: heard our own test tone");
        Ok(ExitCode::SUCCESS)
    } else {
        println!("{NO_PERMISSION}");
        Ok(ExitCode::from(3))
    }
}

const NO_PERMISSION: &str = "macOS gives us silence, so the audio recording permission is missing.\n\
    Turn it on in System Settings > Privacy & Security > Screen & System Audio Recording, then start again.";

/// Plays a very quiet tone from a helper and tries to capture it. Without permission macOS returns silence, not an error.
fn has_permission() -> Res<bool> {
    let player = helper(&strings(&["tone", "--freq", "997"]), Stdio::null())?;
    let id = wait_for_process(player.0.id() as i32)?;
    let l = listen(
        Tap::stereo(&[id], false)?,
        &hal::default_output()?,
        997.0,
        LEVEL,
    )?;
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
        let f = l.found.load();
        if (f.level - 1.0).abs() < 0.05 {
            return Ok(true);
        }
    }
    Ok(false)
}

fn parse_route(s: &str) -> Res<RouteSpec> {
    let (app, rest) = s
        .split_once('=')
        .ok_or("a route looks like APP=VOLUME or APP=VOLUME@UID")?;
    let (vol, out) = rest
        .split_once('@')
        .map_or((rest, None), |(v, o)| (v, Some(o.to_string())));
    let vol: f32 = vol
        .parse()
        .map_err(|_| format!("'{vol}' is not a volume"))?;
    if !(0.0..=100.0).contains(&vol) {
        return Err("volume goes from 0 to 100".into());
    }
    let app = app
        .parse()
        .map_or_else(|_| App::Bundle(app.to_string()), App::Pid);
    Ok(RouteSpec {
        app,
        output: out,
        fallback: Vec::new(),
        beside: None,
        hush: Vec::new(),
        volume: vol / 100.0,
        control: true,
        clean: false,
        check: None,
    })
}

fn run(args: &[String]) -> Res<ExitCode> {
    let mut specs = args
        .iter()
        .filter(|a| a.contains('='))
        .map(|a| parse_route(a))
        .collect::<Res<Vec<_>>>()?;
    if specs.is_empty() {
        return Err("nothing to route. Example: run com.apple.Music=40".into());
    }
    if let Some(list) = opt(args, "--check") {
        for (s, f) in specs.iter_mut().zip(list.split(',')) {
            s.check = f.parse().ok().map(|f| (f, LEVEL));
        }
    }
    if args.iter().any(|a| a == "--clean") {
        specs.iter_mut().for_each(|s| s.clean = true);
    }
    let names: Vec<String> = args.iter().filter(|a| a.contains('=')).cloned().collect();
    let base: Vec<f32> = specs.iter().map(|s| s.volume).collect();
    let stats = args.iter().any(|a| a == "--stats");
    let vary: Option<u64> = opt(args, "--vary").and_then(|v| v.parse().ok());
    hal::allow_sleep()?;
    // Taking over an app without permission would only silence it, so check first.
    if !has_permission()? {
        eprintln!("{NO_PERMISSION}");
        return Ok(ExitCode::from(3));
    }
    let engine = Engine::start(
        specs,
        Box::new(move |i, m| eprintln!("{} {}: {m}", clock(), names[i])),
    );
    let started = Instant::now();
    let mut half = false;
    loop {
        std::thread::sleep(Duration::from_secs(1));
        if let Some(v) = vary {
            let want = (started.elapsed().as_secs() / v.max(1)) % 2 == 1;
            if want != half {
                half = want;
                for (r, b) in engine.routes.iter().zip(&base) {
                    r.set_volume(if half { b / 2.0 } else { *b });
                }
                eprintln!(
                    "{} volume {}",
                    clock(),
                    if half { "halved" } else { "restored" }
                );
            }
        }
        if stats {
            let (cpu, mem) = usage();
            let mut line = format!("cpu={cpu} mem={mem} allocs={}", rt::allocs());
            for (i, r) in engine.routes.iter().enumerate() {
                let (h, p) = r.position.load().unwrap_or_default();
                line += &format!(
                    " clicks{i}={} drops{i}={} rebuilds{i}={} host{i}={h} pos{i}={p}",
                    r.clicks.load(Relaxed),
                    r.dropouts.load(Relaxed),
                    r.rebuilds.load(Relaxed)
                );
                if let Some((s, d)) = &*r.io.lock().unwrap() {
                    let (age, lead) = s.latency.load().unwrap_or_default();
                    line += &format!(
                        " jumps{i}={} over{i}={} longest{i}={} age{i}={age} lead{i}={lead} ppm{i}={}",
                        s.jumps.load(Relaxed),
                        s.overloads.load(Relaxed),
                        s.longest_ns.load(Relaxed),
                        s.clock_ppm(d.rate).unwrap_or(0.0)
                    );
                }
            }
            println!("{line}");
        }
    }
}

/// Plays the tone on one device until dropped.
struct Playing {
    io: IoProc,
    dev: Device,
    position: Arc<Snapshot>,
}

fn play(dev: Device, freq: f64, level: f64) -> Res<Playing> {
    let mut t = Tone::new(freq, dev.rate, level);
    let position = Arc::new(Snapshot::default());
    let p2 = position.clone();
    let io = IoProc::new(dev.id, move |io| {
        p2.store(io.out_time, t.position() as f64);
        let mut first = true;
        for o in io.outputs() {
            if first {
                for f in o.data.chunks_exact_mut(o.channels) {
                    f.fill(t.next_sample());
                }
            } else {
                o.data.fill(0.0);
            }
            first = false;
        }
    })?;
    io.start()?;
    Ok(Playing { io, dev, position })
}

fn tone(args: &[String]) -> Res<ExitCode> {
    let freq: f64 = need(args, "--freq")?.parse()?;
    let level = level(opt(args, "--db"))?;
    let fixed = opt(args, "--out");
    let stop_after: Option<u64> = opt(args, "--seconds").and_then(|v| v.parse().ok());
    let mut now = Some(play(find_device(fixed)?, freq, level)?);
    let begin = Instant::now();
    let mut ticks = 0u32;
    loop {
        std::thread::sleep(Duration::from_millis(100));
        ticks += 1;
        if stop_after.is_some_and(|s| begin.elapsed().as_secs() >= s) {
            now = None;
            continue;
        }
        // Without --out, move along when the default output changes, as ordinary apps do.
        if fixed.is_none()
            && let Ok(d) = hal::default_output()
            && now
                .as_ref()
                .is_none_or(|p| p.dev.id != d.id || p.dev.rate != d.rate)
        {
            drop(now.take()); // stop on the old device first
            now = play(d, freq, level).ok();
        }
        if let Some(p) = now.as_ref().filter(|_| ticks.is_multiple_of(10)) {
            let (h, pos) = p.position.load().unwrap_or_default();
            println!(
                "host={h} pos={pos} jumps={} over={} ppm={}",
                p.io.stats.jumps.load(Relaxed),
                p.io.stats.overloads.load(Relaxed),
                p.io.stats.clock_ppm(p.dev.rate).unwrap_or(0.0)
            );
        }
    }
}

/// Checks from outside what process `--pid` hands to device `--out`.
fn verify(args: &[String]) -> Res<ExitCode> {
    let id = wait_for_process(need(args, "--pid")?.parse()?)?;
    let dev = find_device(opt(args, "--out"))?;
    let l = listen(
        Tap::on_device(&[id], &dev.uid)?,
        &dev,
        need(args, "--freq")?.parse()?,
        LEVEL,
    )?;
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let f = l.found.load();
        let (h, p) = l.position.load().unwrap_or_default();
        println!(
            "host={h} pos={p} clicks={} drops={} level={} worst={} samples={} jumps={} over={}",
            f.clicks,
            f.dropout_samples,
            f.level,
            f.worst,
            f.samples,
            l.io.stats.jumps.load(Relaxed),
            l.io.stats.overloads.load(Relaxed)
        );
    }
}

// --- Test 1 -------------------------------------------------------------------------------------------------------

type Latest = Arc<Mutex<HashMap<String, f64>>>;

/// Starts a helper and keeps the newest value of everything it prints.
fn watch(args: Vec<String>) -> Res<(Helper, Latest)> {
    let mut h = helper(&args, Stdio::piped())?;
    let out = h.0.stdout.take().ok_or("no output")?;
    let latest = Latest::default();
    let l2 = latest.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            let mut m = l2.lock().unwrap();
            for (k, v) in line.split(' ').filter_map(|w| w.split_once('=')) {
                m.insert(k.to_string(), v.parse().unwrap_or(f64::NAN));
            }
        }
    });
    Ok((h, latest))
}

fn soak(args: &[String]) -> Res<ExitCode> {
    let outs = [
        need(args, "--a")?.to_string(),
        need(args, "--b")?.to_string(),
    ];
    let minutes: u64 = need(args, "--minutes")?.parse()?;
    let mut log = std::fs::File::create(need(args, "--log")?)?;
    let freqs = [997.0, 1499.0];
    let src = find_device(opt(args, "--source"))?;
    let rate = src.rate;
    let out_rates = [
        find_device(Some(&outs[0]))?.rate,
        find_device(Some(&outs[1]))?.rate,
    ];

    let mut tones = Vec::new();
    for f in freqs {
        tones.push(watch(strings(&[
            "tone",
            "--freq",
            &f.to_string(),
            "--out",
            &src.uid,
        ]))?);
    }
    let mut run_args = strings(&["run", "--stats", "--check", "997,1499"]);
    for (t, o) in tones.iter().zip(&outs) {
        run_args.push(format!("{}=100@{o}", t.0.0.id()));
    }
    let engine = watch(run_args)?;
    let epid = engine.0.0.id().to_string();
    let mut checks = Vec::new();
    for (f, o) in freqs.iter().zip(&outs) {
        checks.push(watch(strings(&[
            "verify",
            "--pid",
            &epid,
            "--out",
            o,
            "--freq",
            &f.to_string(),
        ]))?);
    }

    let every = Duration::from_secs(if minutes <= 10 { 10 } else { 60 });
    let mut head = "time,cpu_pct,mem_kb,rt_allocs".to_string();
    for c in ["a", "b"] {
        for k in [
            "engine_clicks",
            "engine_drops",
            "engine_jumps",
            "engine_overloads",
            "rebuilds",
            "longest_us",
            "age_ms",
            "lead_ms",
            "out_ppm",
            "tone_jumps",
            "tone_overloads",
            "tone_ppm",
            "engine_delay_ms",
            "check_delay_ms",
            "check_clicks",
            "check_drops",
            "check_level",
            "check_worst",
            "check_samples",
            "check_jumps",
        ] {
            head += &format!(",{c}_{k}");
        }
    }
    writeln!(log, "{head}")?;
    println!(
        "source {} -> a {} | b {}, {minutes} min",
        src.name, outs[0], outs[1]
    );

    let begin = Instant::now();
    let mut last_cpu: Option<(f64, Instant)> = None;
    let mut unwrap = [[None::<f64>; 2]; 2];
    let mut rows = 0;
    while begin.elapsed() < Duration::from_secs(minutes * 60) {
        std::thread::sleep(every);
        for h in tones.iter_mut().chain(&mut checks) {
            if let Some(s) = h.0.0.try_wait()? {
                return Err(format!("a test helper ended early ({s})").into());
            }
        }
        let e = engine.1.lock().unwrap().clone();
        let g = |m: &HashMap<String, f64>, k: &str| m.get(k).copied().unwrap_or(f64::NAN);
        let cpu = g(&e, "cpu");
        let pct = last_cpu.map_or(f64::NAN, |(c, t)| {
            (cpu - c) / t.elapsed().as_secs_f64() * 100.0
        });
        last_cpu = Some((cpu, Instant::now()));
        let mut row = format!(
            "{},{pct:.2},{:.0},{}",
            clock(),
            g(&e, "mem") / 1024.0,
            g(&e, "allocs")
        );
        for i in 0..2 {
            let t = tones[i].1.lock().unwrap().clone();
            let c = checks[i].1.lock().unwrap().clone();
            // Delay between the tone leaving its app and being heard at a point, known up to whole cycles.
            let cycle = 1.0 / freqs[i];
            let mut delay = |n: usize, host: f64, pos: f64| {
                // Seconds of tone played so far, at the source and at the listener. The two can differ in sample rate.
                let at = g(&t, "pos") / rate + (host - g(&t, "host")) * (1.0 + g(&t, "ppm") / 1e6);
                let raw = at - pos / out_rates[i];
                let old = *unwrap[i][n].get_or_insert(raw.rem_euclid(cycle));
                let d = raw + cycle * ((old - raw) / cycle).round();
                if d.is_finite() {
                    unwrap[i][n] = Some(d);
                }
                d * 1000.0
            };
            let de = delay(0, g(&e, &format!("host{i}")), g(&e, &format!("pos{i}")));
            let dc = delay(1, g(&c, "host"), g(&c, "pos"));
            let k = |n: &str| g(&e, &format!("{n}{i}"));
            row += &format!(
                ",{},{},{},{},{},{:.1},{:.3},{:.3},{:.2},{},{},{:.2},{de:.4},{dc:.4},{},{},{:.4},{:.6},{},{}",
                k("clicks"),
                k("drops"),
                k("jumps"),
                k("over"),
                k("rebuilds"),
                k("longest") / 1000.0,
                k("age") * 1000.0,
                k("lead") * 1000.0,
                k("ppm"),
                g(&t, "jumps"),
                g(&t, "over"),
                g(&t, "ppm"),
                g(&c, "clicks"),
                g(&c, "drops"),
                g(&c, "level"),
                g(&c, "worst"),
                g(&c, "samples"),
                g(&c, "jumps"),
            );
        }
        writeln!(log, "{row}")?;
        rows += 1;
    }
    println!("finished, {rows} rows");
    Ok(ExitCode::SUCCESS)
}

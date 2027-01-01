//! Tests 2 to 5 of docs/feasibility.md. Each is one command.

use super::*;

fn say(i: usize, m: &str) {
    println!("{}   [route {}] {m}", clock(), i + 1);
}

/// Watches one route from outside the audio path.
struct Eye {
    route: Arc<volumutt_engine::engine::RouteShared>,
    heard: u64,
    clicks: u64,
    at: Instant,
}

impl Eye {
    fn new(route: &Arc<volumutt_engine::engine::RouteShared>) -> Self {
        Self {
            route: route.clone(),
            heard: 0,
            clicks: 0,
            at: Instant::now(),
        }
    }

    /// UID of the device now in use.
    fn device(&self) -> Option<String> {
        self.route
            .io
            .lock()
            .unwrap()
            .as_ref()
            .map(|(_, d)| d.uid.clone())
    }

    /// Waits until the route carries clean sound for a full second, on `uid` if given. Returns the time it took.
    fn wait_clean(&mut self, uid: Option<&str>, limit: Duration) -> Option<Duration> {
        let begin = Instant::now();
        let mut clean_since: Option<Instant> = None;
        while begin.elapsed() < limit {
            std::thread::sleep(Duration::from_millis(100));
            let (heard, clicks) = (
                self.route.heard.load(Relaxed),
                self.route.clicks.load(Relaxed),
            );
            let moving = heard > self.heard && clicks == self.clicks;
            let right_place = uid.is_none_or(|u| self.device().as_deref() == Some(u));
            (self.heard, self.clicks, self.at) = (heard, clicks, Instant::now());
            if !(moving && right_place) {
                clean_since = None;
                continue;
            }
            let since = *clean_since.get_or_insert(self.at);
            if since.elapsed() >= Duration::from_secs(1) {
                return Some(since - begin);
            }
        }
        None
    }
}

fn ready() -> Res<bool> {
    let ok = has_permission()?;
    if !ok {
        println!("{NO_PERMISSION}");
    }
    Ok(ok)
}

/// Whether macOS lists this Bluetooth device as connected. Only reads. AirPods vanish as an output as soon as they leave
/// the ears, while the Bluetooth link stays up for a while, so the output list alone can't show a real disconnect.
fn linked(name: &str) -> bool {
    let out = Command::new("/usr/sbin/system_profiler")
        .arg("SPBluetoothDataType")
        .output();
    out.is_ok_and(|o| listed_as_connected(&String::from_utf8_lossy(&o.stdout), name))
}

fn listed_as_connected(report: &str, name: &str) -> bool {
    let mut connected = false;
    for line in report.lines().map(str::trim) {
        match line {
            "Connected:" => connected = true,
            "Not Connected:" => connected = false,
            _ if connected && line.strip_suffix(':') == Some(name) => return true,
            _ => {}
        }
    }
    false
}

pub fn recover(args: &[String]) -> Res<ExitCode> {
    let rounds: u32 = need(args, "--rounds")?.parse()?;
    let unplug = opt(args, "--unplug");
    if unplug.is_none() && !args.iter().any(|a| a == "--sleep") {
        return Err("choose --unplug UID or --sleep".into());
    }
    if !ready()? {
        return Ok(ExitCode::from(3));
    }
    // Loud enough to notice, still quiet: -40 dB.
    let db = "-40";
    let mut outs: Vec<Option<String>> = vec![unplug.map(str::to_string)];
    if unplug.is_none() {
        // Sleep: the default output, plus one other if there is one.
        let default = hal::default_output()?.uid;
        outs[0] = Some(default.clone());
        outs.extend(
            hal::output_devices()
                .into_iter()
                .map(|d| d.uid)
                .find(|u| *u != default)
                .map(Some),
        );
    }
    let (mut players, mut specs) = (Vec::new(), Vec::new());
    for (o, f) in outs.iter().zip([997.0, 1499.0]) {
        let p = helper(
            &strings(&["tone", "--db", db, "--freq", &f.to_string()]),
            Stdio::null(),
        )?;
        specs.push(RouteSpec {
            app: App::Pid(p.0.id() as i32),
            output: o.clone(),
            fallback: Vec::new(),
            beside: None,
            hush: Vec::new(),
            volume: 1.0,
            control: true,
            clean: false,
            check: Some((f, level(Some(db))?)),
        });
        players.push(p);
    }
    hal::allow_sleep()?;
    let engine = Engine::start(specs, Box::new(say));
    let mut eyes: Vec<Eye> = engine.routes.iter().map(Eye::new).collect();
    for (e, o) in eyes.iter_mut().zip(&outs) {
        e.wait_clean(o.as_deref(), Duration::from_secs(20))
            .ok_or("sound did not start")?;
    }
    println!("{} ready, sound is playing", clock());
    let name = match unplug {
        Some(u) => find_device(Some(u))?.name,
        None => String::new(),
    };
    if unplug.is_some() && !linked(&name) {
        return Err(format!("macOS doesn't list '{name}' as a connected Bluetooth device").into());
    }

    let mut good = 0;
    for n in 1..=rounds {
        let ok = match unplug {
            Some(uid) => {
                println!("\n>>> Round {n} of {rounds}: put the AirPods in their case and close it");
                while eyes[0].device().as_deref() == Some(uid) {
                    std::thread::sleep(Duration::from_millis(50));
                }
                let away = eyes[0].wait_clean(None, Duration::from_secs(10));
                match away {
                    Some(t) => println!(
                        "sound moved to the default output after {:.1} s",
                        t.as_secs_f64()
                    ),
                    None => println!("FAILED: no sound while disconnected"),
                }
                println!("keep the case closed until the link drops, up to a minute...");
                let begin = Instant::now();
                while linked(&name) && begin.elapsed() < Duration::from_secs(90) {
                    std::thread::sleep(Duration::from_millis(500));
                }
                let dropped = !linked(&name);
                if dropped {
                    println!("{} Bluetooth link is down", clock());
                } else {
                    println!("the Bluetooth link never dropped, so this round doesn't count");
                }
                println!(">>> now take them out and put them in your ears");
                while !hal::output_devices().iter().any(|d| d.uid == uid) {
                    std::thread::sleep(Duration::from_millis(50));
                }
                let back = eyes[0].wait_clean(Some(uid), Duration::from_secs(10));
                match back {
                    Some(t) => println!("sound back in the headset after {:.1} s", t.as_secs_f64()),
                    None => println!("FAILED: no sound in the headset within 10 s"),
                }
                away.is_some() && back.is_some() && dropped
            }
            None => {
                let before = sleep_offset();
                println!("\n{} round {n} of {rounds}: waiting for sleep", clock());
                while sleep_offset() - before < 0.5 {
                    std::thread::sleep(Duration::from_millis(100));
                }
                let slept = sleep_offset() - before;
                println!("{} awake after {slept:.0} s", clock());
                let mut all = slept >= 5.0;
                if !all {
                    println!("too short to count: something woke the Mac early");
                }
                for (i, (e, o)) in eyes.iter_mut().zip(&outs).enumerate() {
                    // A monitor can take a while to come back, so allow 20 s.
                    match e.wait_clean(o.as_deref(), Duration::from_secs(20)) {
                        Some(t) => println!(
                            "output {}: sound back after {:.1} s",
                            i + 1,
                            t.as_secs_f64()
                        ),
                        None => {
                            println!("output {}: FAILED, no clean sound within 20 s", i + 1);
                            all = false;
                        }
                    }
                }
                println!("round {n} done");
                all
            }
        };
        good += u32::from(ok);
    }
    println!("\nRESULT: {good} of {rounds} passed");
    Ok(if good == rounds {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Carries a call app's sound for a while, changes its volume every minute, and logs delay and faults.
pub fn call(args: &[String]) -> Res<ExitCode> {
    let app = need(args, "--app")?;
    let minutes: u64 = need(args, "--minutes")?.parse()?;
    if !ready()? {
        return Ok(ExitCode::from(3));
    }
    hal::allow_sleep()?;
    let spec = RouteSpec {
        app: App::Bundle(app.into()),
        output: opt(args, "--out").map(str::to_string),
        fallback: Vec::new(),
        beside: None,
        hush: Vec::new(),
        volume: 1.0,
        control: true,
        clean: false,
        check: None,
    };
    let engine = Engine::start(vec![spec], Box::new(say));
    let r = &engine.routes[0];
    println!("waiting for {app} to play sound");
    while r.heard.load(Relaxed) == 0 {
        std::thread::sleep(Duration::from_millis(200));
    }
    println!("minute  volume  delay_ms  skipped  overloads  rebuilds  sound_s");
    let mut first: Option<f64> = None;
    let mut worst = 0f64;
    for m in 1..=minutes {
        let v = if m % 2 == 0 { 0.5 } else { 1.0 };
        r.set_volume(v);
        std::thread::sleep(Duration::from_secs(60));
        let Some((s, d)) = r.io.lock().unwrap().clone() else {
            println!("{m:>6}  not connected");
            continue;
        };
        let (age, lead) = s.latency.load().unwrap_or_default();
        let delay = (age + lead) * 1000.0;
        worst = worst.max((delay - *first.get_or_insert(delay)).abs());
        println!(
            "{m:>6}  {:>5.0}%  {delay:>8.2}  {:>7}  {:>9}  {:>8}  {:>7.0}",
            v * 100.0,
            s.jumps.load(Relaxed),
            s.overloads.load(Relaxed),
            r.rebuilds.load(Relaxed),
            r.heard.load(Relaxed) as f64 / d.rate
        );
    }
    println!("RESULT: delay moved by at most {worst:.2} ms");
    Ok(ExitCode::SUCCESS)
}

/// Silences a hum with the engine, then kills the engine with SIGKILL, over and over. A tap hears an app before it is
/// muted, so software can't tell whether the hum is back on the speaker. A person has to listen.
pub fn kill(args: &[String]) -> Res<ExitCode> {
    let rounds: u32 = need(args, "--rounds")?.parse()?;
    let player = helper(
        &strings(&["tone", "--db", "-40", "--freq", "440"]),
        Stdio::null(),
    )?;
    let pid = player.0.id();
    wait_for_process(pid as i32)?;
    println!(
        "You should hear a quiet hum on {}",
        hal::default_output()?.name
    );
    std::thread::sleep(Duration::from_secs(2));
    for n in 1..=rounds {
        let mut engine = helper(
            &strings(&["run", "--stats", &format!("{pid}=0")]),
            Stdio::piped(),
        )?;
        // The first line of numbers comes a second after the engine has taken over.
        let out = engine.0.stdout.take().ok_or("no output")?;
        if BufReader::new(out).lines().next().is_none() {
            return Err("the engine did not start".into());
        }
        println!("round {n} of {rounds}: silent now, killing the engine, the hum should return");
        drop(engine); // SIGKILL
        std::thread::sleep(Duration::from_millis(1500));
    }
    println!("finished. The hum stops now.");
    Ok(ExitCode::SUCCESS)
}

/// Drives the same code as the menu bar app, and measures what really comes out.
pub fn mix() -> Res<ExitCode> {
    use volumutt_engine::mixer::Mixer;
    const ME: &str = "dev.volumutt.engine"; // our own helper plays the part of the app
    let path = std::env::temp_dir().join(format!("volumutt-mix-{}.json", std::process::id()));
    let start = || Mixer::start(path.clone(), Box::new(|_, m| println!("  {} {m}", clock())));
    let dev = hal::default_output()?;
    let mut good = true;
    let mut say = |ok: bool, what: String| {
        good &= ok;
        println!("{} {what}", if ok { "PASS" } else { "FAIL" });
    };
    // What we send to the speaker, compared with the tone at `gain`. `None` means nothing at all.
    let measure = |gain: f64| -> Option<(f64, u64)> {
        let me = hal::processes()
            .into_iter()
            .find(|p| p.pid == std::process::id() as i32 && p.playing)?;
        let tap = Tap::on_device(&[me.id], &dev.uid).ok()?;
        let l = listen(tap, &dev, 997.0, LEVEL * gain).ok()?;
        std::thread::sleep(Duration::from_millis(500));
        let before = l.found.load();
        std::thread::sleep(Duration::from_millis(1500));
        let after = l.found.load();
        Some((after.level, after.clicks - before.clicks))
    };
    let near = |m: &Option<(f64, u64)>| m.is_some_and(|(l, c)| (l - 1.0).abs() < 0.05 && c == 0);

    let _tone = helper(&strings(&["tone", "--freq", "997"]), Stdio::null())?;
    let m = start();
    m.set_visible(true);
    std::thread::sleep(Duration::from_secs(2));
    say(m.view().contains(ME), "a playing app is listed".into());
    say(
        measure(1.0).is_none(),
        "an unchanged app is left alone".into(),
    );

    m.set_volume(ME, 0.5);
    std::thread::sleep(Duration::from_secs(2));
    let r = measure(0.25);
    say(
        near(&r),
        format!("slider at 50% plays at a quarter of the level: {r:?}"),
    );

    drop(m); // quit and open again
    std::thread::sleep(Duration::from_millis(500));
    say(
        measure(1.0).is_none(),
        "after quitting we play nothing".into(),
    );
    let m = start();
    std::thread::sleep(Duration::from_secs(2));
    let r = measure(0.25);
    say(
        near(&r),
        format!("the volume is back after a restart: {r:?}"),
    );

    m.set_volume(ME, 1.0);
    std::thread::sleep(Duration::from_secs(1));
    let r = measure(1.0);
    say(
        near(&r),
        format!("slider at 100% plays at the full level: {r:?}"),
    );
    std::thread::sleep(Duration::from_secs(5));
    say(measure(1.0).is_none(), "and then lets go of the app".into());

    drop(m);
    let _ = std::fs::remove_file(&path);
    println!("RESULT: {}", if good { "passed" } else { "FAILED" });
    Ok(if good {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Sends a tone through a route to the AirPlay helper, which plays nothing in this test. Then ends the helper, as if the
/// speaker were gone, and looks where the app goes.
pub fn airplay(args: &[String]) -> Res<ExitCode> {
    use volumutt_engine::airplay::{AirPlay, UID};
    use volumutt_engine::engine::{Hearing, RouteShared};
    if !ready()? {
        return Ok(ExitCode::FAILURE);
    }
    let seconds: u64 = opt(args, "--seconds").unwrap_or("30").parse()?;
    let air = Arc::new(AirPlay::new(
        Some(need(args, "--helper")?.into()),
        &["--silent"],
    ));
    air.open()?;
    let hearing = Arc::new(Hearing::default());
    hearing.trusted.store(true, Relaxed);
    let engine = Engine::start_with(hearing, air.clone(), Box::new(say));
    let tone = helper(&strings(&["tone", "--freq", "440"]), Stdio::null())?;
    let pid = tone.0.id() as i32;
    wait_for_process(pid)?;
    let shared = Arc::new(RouteShared::default());
    let spec = RouteSpec {
        app: App::Pid(pid),
        output: Some(UID.into()),
        fallback: Vec::new(),
        beside: None,
        // The tone is very quiet already. This makes it silent when it moves to the Mac's own output at the end.
        volume: 0.01,
        hush: Vec::new(),
        control: true,
        clean: false,
        check: None,
    };
    engine.set(0, spec, &shared);
    let mut eye = Eye::new(&shared);
    let there = eye.wait_clean(Some(UID), Duration::from_secs(10));
    println!("{} reached the helper: {there:?}", clock());
    if there.is_none() {
        println!("RESULT: FAILED, the helper says {:?}", air.status());
        return Ok(ExitCode::FAILURE);
    }
    let (mut least, mut most) = (f64::MAX, 0f64);
    for i in 0..seconds {
        std::thread::sleep(Duration::from_secs(1));
        let s = air.status();
        let Some((_, w)) = s.waiting.first() else {
            println!("{} nothing is waiting: {s:?}", clock());
            continue;
        };
        // The first seconds still settle.
        if i >= 3 {
            (least, most) = (least.min(*w), most.max(*w));
        }
        if i % 10 == 9 {
            println!("{} waiting {w:.3} s, gaps {}", clock(), s.gaps);
        }
    }
    let gaps = air.status().gaps;
    println!("waiting between {least:.3} and {most:.3} s, gaps {gaps}");
    air.tend(false);
    let back = eye.wait_clean(None, Duration::from_secs(10));
    let to = eye.device();
    println!("speaker gone: plays on {to:?} after {back:?}");
    let ok = there.is_some()
        && gaps == 0
        && least > 0.3
        && most < 1.6
        && back.is_some()
        && to.is_some_and(|u| u != UID);
    println!("RESULT: {}", if ok { "passed" } else { "FAILED" });
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_bluetooth_list() {
        let report = "Bluetooth:\n  Connected:\n    Keys:\n      Address: 1\n  Not Connected:\n    Pods:\n      Address: 2\n";
        assert!(listed_as_connected(report, "Keys"));
        assert!(!listed_as_connected(report, "Pods") && !listed_as_connected(report, "Other"));
    }
}

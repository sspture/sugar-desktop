use std::{
    env,
    path::PathBuf,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::json;
use sugar_core::{EventQuotas, GoalActor, GoalConfig, GoalLedger, GoalSection, round::RoundConfig};
use sugar_driver::{
    AdbDriver, DriverAccess, DriverError, MuMuInstallation, MuMuIpcDriver, TimedDriver,
};
use sugar_runner::{LiveObserver, Observer};
use sugar_vision::{Config, RgbaFrame, StubOcr};

const COUNT: usize = 100;
const LIMIT: Duration = Duration::from_secs(3);

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let assets = args
        .next()
        .context("usage: capture-bench <runtime-data.zip> [adb executable] [instance id]")?;
    let adb = args
        .next()
        .map_or_else(|| PathBuf::from("adb"), PathBuf::from);
    let instance_id = args
        .next()
        .map(|value| value.to_string_lossy().parse::<u32>())
        .transpose()?;
    if args.next().is_some() {
        bail!("too many arguments");
    }
    let installation = match MuMuInstallation::discover() {
        Ok(installation) => installation,
        Err(DriverError::BackendUnavailable(_)) => {
            println!(
                "{}",
                json!({"status":"skipped","reason":"no MuMu installation"})
            );
            return Ok(());
        }
        Err(error) => return Err(anyhow!("discovery: {error:?}")),
    };
    let instances = installation
        .instances(LIMIT)
        .await
        .map_err(|error| anyhow!("instances: {error:?}"))?;
    let mut candidates = instances
        .iter()
        .filter(|instance| instance.running && instance_id.is_none_or(|id| id == instance.id));
    let Some(instance) = candidates.next() else {
        println!(
            "{}",
            json!({"status":"skipped","reason":"no matching running MuMu instance"})
        );
        return Ok(());
    };
    if candidates.next().is_some() {
        bail!("more than one running MuMu instance; choose an ID");
    }
    let native = MuMuIpcDriver::connect(&installation, instance, DriverAccess::ReadOnly, LIMIT)
        .await
        .map_err(|error| anyhow!("MuMu connection: {error:?}"))?;
    let mut ipc = TimedDriver::new(native, LIMIT);
    match ipc.capture_rgba().await {
        Ok(_) => {}
        Err(DriverError::InvalidFrame(reason)) => {
            println!(
                "{}",
                json!({"status":"skipped","instance":instance.id,"reason":reason})
            );
            return Ok(());
        }
        Err(error) => bail!("initial SDK capture: {error:?}"),
    }
    let serial = instance
        .adb_serial()
        .context("running instance has no ADB endpoint")?;
    let mut adb = TimedDriver::new(
        AdbDriver::read_only(adb, serial).map_err(|error| anyhow!("ADB endpoint: {error:?}"))?,
        LIMIT,
    );
    let mut observer = LiveObserver::load(
        PathBuf::from(assets),
        Config {
            farming_mode: true,
            ..Config::default()
        },
        StubOcr::default(),
        None,
    )?;
    let mut rules = RoundConfig::default();
    observer.prepare(&mut rules);
    let goals = GoalLedger::new(GoalConfig {
        actor: GoalActor::Top,
        section: GoalSection::FullFlow,
        opening_chapter: false,
        linked_s3: false,
        quotas: EventQuotas::default(),
        targets: Vec::new(),
    });
    let mut capture_ms = Vec::with_capacity(COUNT);
    let mut total_ms = Vec::with_capacity(COUNT);
    let mut adb_ms = Vec::with_capacity(COUNT);
    let mut direct = Stats::default();
    let mut bracket = Stats::default();
    let mut sampled = Stats::default();
    let mut wrong_vertical = Stats::default();
    let mut wrong_channel = Stats::default();
    let focus = adb.foreground_package().await.ok().flatten();
    let mut native_size = None;
    let mut pages = std::collections::BTreeMap::new();
    // Timing includes only the native capture and vision bridge, with no queued ADB operation.
    for i in 0..COUNT {
        let started = Instant::now();
        let frame = ipc
            .capture_rgba()
            .await
            .map_err(|error| anyhow!("IPC frame {i}: {error:?}"))?;
        capture_ms.push(ms(started));
        let observed = observer.observe(&frame, i as u64 + 1, &rules, &goals)?;
        total_ms.push(ms(started));
        if native_size
            .replace(frame.source_size())
            .is_some_and(|size| size != frame.source_size())
        {
            bail!("MuMu orientation changed during benchmark");
        }
        *pages
            .entry(observed.diagnosis.frame.page.raw())
            .or_insert(0) += 1;
    }
    // Compare adjacent frames and sample more densely while ADB is capturing.
    for i in 0..COUNT {
        let before = ipc
            .capture_rgba()
            .await
            .map_err(|error| anyhow!("IPC before ADB {i}: {error:?}"))?;
        let started = Instant::now();
        let (frame, duration, window) = {
            let mut frames = Vec::with_capacity(32);
            let mut screenshot = std::pin::pin!(adb.capture_rgba());
            let image = loop {
                tokio::select! {
                    biased;
                    result = &mut screenshot => {
                        break result.map_err(|error| anyhow!("ADB frame {i}: {error:?}"))?
                    }
                    result = async {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                        ipc.capture_rgba().await
                    }, if frames.len() < 32 => {
                        frames.push(result.map_err(|error| anyhow!("IPC during ADB {i}: {error:?}"))?);
                    }
                }
            };
            (image, ms(started), frames)
        };
        adb_ms.push(duration);
        let after = ipc
            .capture_rgba()
            .await
            .map_err(|error| anyhow!("IPC after ADB {i}: {error:?}"))?;
        let pre = pixel_match(&before, &frame)?;
        let post = pixel_match(&after, &frame)?;
        direct.record(pre);
        bracket.record(pre.max(post));
        let mut best = if pre >= post {
            (&before, pre)
        } else {
            (&after, post)
        };
        for candidate in &window {
            let matched = pixel_match(candidate, &frame)?;
            if matched > best.1 {
                best = (candidate, matched);
            }
            if best.1 == 1280 * 720 {
                break;
            }
        }
        sampled.record(best.1);
        let (swapped, inverted) = rejected_layout_matches(best.0, &frame);
        wrong_channel.record(swapped);
        wrong_vertical.record(inverted);
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "status":"measured", "instance":instance.id, "name":instance.name, "foreground_package":focus, "source_size":native_size,
            "capture_samples":COUNT, "pair_samples":COUNT, "pixels_per_frame":1280*720,
            "ipc_ms":percentiles(capture_ms), "adb_ms":percentiles(adb_ms),
            "ipc_plus_vision_ms":percentiles(total_ms), "recognized_pages": pages,
            "pixel_comparison": {
                "before":direct.summary(), "best_adjacent":bracket.summary(), "best_in_window":sampled.summary(),
                "red_blue_swapped_negative":wrong_channel.summary(), "vertical_flip_negative":wrong_vertical.summary()
            }
        }))?
    );
    Ok(())
}

fn pixel_match(native: &RgbaFrame, adb: &RgbaFrame) -> Result<usize> {
    if native.source_size() != adb.source_size() {
        bail!(
            "incompatible physical frame sizes {:?} and {:?}",
            native.source_size(),
            adb.source_size()
        );
    }
    Ok(native
        .bytes()
        .as_chunks::<4>()
        .0
        .iter()
        .zip(adb.bytes().as_chunks::<4>().0.iter())
        .filter(|(a, b)| a == b)
        .count())
}

fn rejected_layout_matches(ipc: &RgbaFrame, adb: &RgbaFrame) -> (usize, usize) {
    let stride = ipc.source_size()[0] as usize * 4;
    let swapped = ipc
        .bytes()
        .as_chunks::<4>()
        .0
        .iter()
        .zip(adb.bytes().as_chunks::<4>().0.iter())
        .filter(|(a, b)| [a[2], a[1], a[0], a[3]] == **b)
        .count();
    let reversed = ipc
        .bytes()
        .chunks_exact(stride)
        .rev()
        .zip(adb.bytes().chunks_exact(stride))
        .map(|(a, b)| {
            a.as_chunks::<4>()
                .0
                .iter()
                .zip(b.as_chunks::<4>().0.iter())
                .filter(|(a, b)| a == b)
                .count()
        })
        .sum();
    (swapped, reversed)
}

#[derive(Default)]
struct Stats {
    exact: usize,
    pixels: usize,
    worst: Option<usize>,
}

impl Stats {
    fn record(&mut self, matches: usize) {
        self.exact += usize::from(matches == 1280 * 720);
        self.pixels += matches;
        self.worst = Some(self.worst.map_or(matches, |previous| previous.min(matches)));
    }

    fn summary(&self) -> serde_json::Value {
        json!({"exact_pairs":self.exact, "equal_pixels":self.pixels, "worst_equal_pixels":self.worst,
               "total_pixels":COUNT*1280*720})
    }
}

fn ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1_000.0
}

fn percentiles(mut data: Vec<f64>) -> serde_json::Value {
    data.sort_by(f64::total_cmp);
    json!({"p50":data[data.len().div_ceil(2)-1], "p95":data[(data.len()*95).div_ceil(100)-1]})
}

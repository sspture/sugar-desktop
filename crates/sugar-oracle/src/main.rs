mod m3b_route_diff;
mod route_diff;
use anyhow::{Context, Result, bail, ensure};
use flate2::read::ZlibDecoder;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::{self, File},
    io::{BufRead, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use sugar_assets::Assets;
use sugar_driver::{ReplayDriver, TimedDriver};
use sugar_vision::{Config, FRAME_BYTES, Observation, Recognizer, RgbaFrame, Session, StubOcr};

#[derive(Deserialize)]
struct Golden {
    image: String,
    original_sha256: String,
    rgba_sha256: String,
    direction: u8,
    config: Config,
    frame: Observation,
    auxiliary: Map<String, Value>,
    proof: Option<String>,
    elapsed_ns: u64,
}

#[derive(Serialize)]
struct Latency {
    p50_ms: f64,
    p95_ms: f64,
}

fn latency(mut ns: Vec<u64>) -> Result<Latency> {
    ensure!(!ns.is_empty(), "no benchmark samples");
    ns.sort_unstable();
    let percentile = |percent: usize| ns[(ns.len() * percent).div_ceil(100) - 1] as f64 / 1e6;
    Ok(Latency {
        p50_ms: percentile(50),
        p95_ms: percentile(95),
    })
}

fn digest_string(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn load_frame(dir: &Path, sha: &str) -> Result<RgbaFrame> {
    ensure!(digest_string(sha), "invalid fixture hash");
    let path = dir.join(format!("{sha}.rgba.zlib"));
    let file = File::open(&path).with_context(|| path.display().to_string())?;
    let mut bytes = Vec::with_capacity(FRAME_BYTES);
    ZlibDecoder::new(file)
        .take(FRAME_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        format!("{:x}", Sha256::digest(&bytes)) == sha,
        "RGBA hash mismatch for {}",
        path.display()
    );
    RgbaFrame::new(bytes)
}

fn difference(out: &mut BTreeMap<String, Value>, label: &str, expected: &Value, actual: &Value) {
    if expected == actual {
        return;
    }
    if let (Some(left), Some(right)) = (expected.as_object(), actual.as_object()) {
        for name in left.keys().chain(right.keys()).collect::<BTreeSet<_>>() {
            let path = format!("{label}.{name}");
            match (left.get(name), right.get(name)) {
                (Some(l), Some(r)) => difference(out, &path, l, r),
                (l, r) => {
                    out.insert(path,json!({"expected":l,"actual":r,"expected_present":l.is_some(),"actual_present":r.is_some()}));
                }
            }
        }
    } else {
        out.insert(
            label.to_owned(),
            json!({"expected":expected,"actual":actual}),
        );
    }
}

async fn run(assets: Assets, gold: &Path, frames: &Path, out: &Path) -> Result<bool> {
    println!(
        "Assets: {} entries, {} checked JSON keys",
        assets.entries.len(),
        assets.json_fields
    );
    let recognizer = Recognizer::new(&assets, Some(sugar_vision::FLOAT_EXCLUSION))?;
    let ocr = StubOcr::default();
    fs::create_dir_all(out)?;
    let mut rust = BufWriter::new(File::create(out.join("rust-observations.jsonl"))?);
    let mut diff = BufWriter::new(File::create(out.join("differences.jsonl"))?);
    let mut python_ns = Vec::new();
    let mut rust_ns = Vec::new();
    let mut count = 0;
    let mut matches = 0;
    let mut page_matches = 0;
    let mut cases = BTreeMap::new();
    let mut fields = BTreeMap::<String, usize>::new();
    let mut by_page = BTreeMap::<u16, [usize; 2]>::new();
    let mut aux = 0;
    let mut aux_matches = 0;
    let mut current = None::<(String, RgbaFrame)>;
    for (line, text) in BufReader::new(File::open(gold)?).lines().enumerate() {
        let row: Golden = serde_json::from_str(&text?)
            .with_context(|| format!("invalid golden row {}", line + 1))?;
        ensure!(
            row.direction <= 1 && digest_string(&row.original_sha256),
            "invalid image provenance"
        );
        let bitmap = 1_u8 << row.direction;
        let key = (
            row.image.clone(),
            row.original_sha256.clone(),
            row.rgba_sha256.clone(),
        );
        let directions = cases.entry(key).or_insert(0_u8);
        ensure!(*directions & bitmap == 0, "duplicate replay case");
        *directions |= bitmap;
        if current
            .as_ref()
            .is_none_or(|(sha, _)| sha != &row.rgba_sha256)
        {
            current = Some((
                row.rgba_sha256.clone(),
                load_frame(frames, &row.rgba_sha256)?,
            ));
        }
        let frame = &current.as_ref().context("missing captured frame")?.1;
        let chosen = if row.direction == 0 {
            frame.clone()
        } else {
            frame.reversed()
        };
        let mut driver = TimedDriver::new(
            ReplayDriver::new(vec![chosen], None),
            Duration::from_secs(1),
        );
        let frame = driver
            .capture_rgba()
            .await
            .map_err(|e| anyhow::anyhow!("replay capture {e:?}"))?;
        let timer = Instant::now();
        let result = recognizer.read(&frame, &mut Session::default(), &row.config, &ocr);
        let elapsed = timer.elapsed().as_nanos() as u64;
        let actual_aux = recognizer.auxiliary(&frame, &row.config, &result);
        let mut mismatches = BTreeMap::new();
        difference(
            &mut mismatches,
            "frame",
            &serde_json::to_value(&row.frame)?,
            &serde_json::to_value(&result.frame)?,
        );
        difference(
            &mut mismatches,
            "proof",
            &json!(row.proof),
            &json!(result.proof),
        );
        if !row.auxiliary.is_empty() || !actual_aux.is_empty() {
            aux += 1;
            aux_matches += usize::from(row.auxiliary == actual_aux);
            difference(
                &mut mismatches,
                "auxiliary",
                &Value::Object(row.auxiliary),
                &Value::Object(actual_aux.clone()),
            );
        }
        let success = mismatches.is_empty();
        count += 1;
        matches += usize::from(success);
        page_matches += usize::from(row.frame.page_id == result.frame.page_id);
        let summary = by_page.entry(row.frame.page_id).or_default();
        summary[0] += 1;
        summary[1] += usize::from(success);
        python_ns.push(row.elapsed_ns);
        rust_ns.push(elapsed);
        writeln!(
            rust,
            "{}",
            json!({"image":row.image,"direction":row.direction,"frame":result.frame,
            "auxiliary":actual_aux,"proof":result.proof,"missing":result.missing,"elapsed_ns":elapsed})
        )?;
        if !success {
            for label in mismatches.keys() {
                *fields.entry(label.clone()).or_default() += 1;
            }
            writeln!(
                diff,
                "{}",
                json!({"image":row.image,"direction":row.direction,"python_proof":row.proof,
                "rust_proof":result.proof,"mismatches":mismatches,"rust_missing":result.missing})
            )?;
        }
    }
    ensure!(
        cases.values().all(|directions| *directions == 3),
        "golden inputs must include both directions"
    );
    ensure!(count > 0, "no comparable golden frames");
    rust.flush()?;
    diff.flush()?;
    let report = json!({"images":cases.len(),"frames":count,"exact_frames":matches,"page_id_frames":page_matches,
        "auxiliary_frames":aux,"exact_auxiliary_frames":aux_matches,"aspect":"1280x720 + 180 degree",
        "by_expected_page_total_and_exact":by_page,"differing_fields":fields,
        "assets":{"entries":assets.entries.len(),"json_keys":assets.json_fields},
        "latency":{"python_v3_111":latency(python_ns)?,"rust":latency(rust_ns)?}});
    fs::write(
        out.join("summary.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(matches == count)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args: Vec<PathBuf> = env::args_os().skip(1).map(PathBuf::from).collect();
    match args.as_slice() {
        [flag, zip, fixture, gold, frames, out] if flag.as_os_str() == "--m3b-route" => {
            m3b_route_diff::run(zip, fixture, gold, frames, out)?
        }
        [flag, zip, fixture, gold, frames, out] if flag.as_os_str() == "--m3-route" => {
            route_diff::run(zip, fixture, gold, frames, out)?
        }
        [zip] => {
            let assets = Assets::load_pinned(zip)?;
            println!(
                "{} entries, {} verified JSON keys",
                assets.entries.len(),
                assets.json_fields
            );
        }
        [flag, zip] if flag.as_os_str() == "--runtime" => {
            let assets = Assets::load_runtime(zip)?;
            println!(
                "{} entries, {} verified JSON keys",
                assets.entries.len(),
                assets.json_fields
            );
        }
        [flag, zip, gold, frames, out] if flag.as_os_str() == "--runtime" => {
            if !run(Assets::load_runtime(zip)?, gold, frames, out).await? {
                bail!("runtime oracle found mismatched frames");
            }
        }
        [zip, gold, frames, out] => {
            if !run(Assets::load_pinned(zip)?, gold, frames, out).await? {
                bail!("golden oracle found mismatched frames");
            }
        }
        _ => bail!("usage: sugar-oracle [--runtime] ZIP [GOLDEN.jsonl RGBA_DIR REPORT_DIR]"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_key_and_explicit_null_are_distinct() {
        let mut result = BTreeMap::new();
        difference(&mut result, "frame", &json!({"optional":null}), &json!({}));
        assert_eq!(result["frame.optional"]["expected_present"], true);
        assert_eq!(result["frame.optional"]["actual_present"], false);
    }
}

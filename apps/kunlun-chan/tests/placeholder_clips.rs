//! Memory of the clip set at 1x and the check of the pack the generator writes (its clips, gaze
//! stills and pointing stills). They are not in git: produce them first with
//! `python -I tools/make_placeholder_clips.py characters/kunlun-chan`, then run
//! `cargo test -p kunlun-chan -- --ignored`.

use std::path::Path;
use std::time::{Duration, Instant};

use kunlun_chan::character::loader::{resident_of, ClipCache, ClipLoader, CountingUploader, Scale};
use kunlun_chan::character::manifest::{ClipId, Manifest};

#[test]
#[ignore = "needs the generated placeholder clips"]
fn the_generated_placeholder_set_at_1x_stays_under_150_mb() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("characters")
        .join("kunlun-chan");
    let manifest = Manifest::default();
    let mut loader = ClipLoader::new(|| {});
    for clip in ClipId::ALL {
        loader.request(clip, manifest.clip_path(&dir, clip, Scale::X1));
    }
    let mut cache = ClipCache::default();
    let mut uploader = CountingUploader::default();
    let started = Instant::now();
    while loader.pending() > 0 {
        assert!(started.elapsed() < Duration::from_secs(120), "decoding took too long");
        match loader.try_recv() {
            Some(Ok(decoded)) => {
                let clip = decoded.clip;
                let once = manifest.is_once(clip);
                let resident = resident_of(decoded, &mut uploader, once, 4);
                cache.insert(clip, resident, ClipId::ALL.len());
            }
            Some(Err((clip, why))) => panic!("{}: {why}", clip.name()),
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    let mib = cache.bytes() as f64 / (1024.0 * 1024.0);
    println!(
        "{} clips, {} frames, {mib:.1} MiB as textures, decoded in {:.1} s",
        cache.len(),
        uploader.frames,
        started.elapsed().as_secs_f64()
    );
    assert_eq!(cache.len(), 9);
    assert!(mib <= 150.0, "{mib:.1} MiB");
}

#[test]
#[ignore = "needs the generated placeholder clips"]
fn the_generated_placeholder_passes_validation() {
    use kunlun_chan::character::validate::validate;

    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("characters")
        .join("kunlun-chan");
    let (manifest, note) = Manifest::load(&dir);
    assert_eq!(note, None);
    let report = validate(&dir, &manifest);
    println!("{}", report.text());
    assert!(report.ok(), "{}", report.text());
    assert_eq!(report.stats.len(), 9);
    // The loops of the generator end where they began and its one-shot clips return to the calm
    // clip; only two of its clips are a little short.
    for stat in &report.stats {
        assert!(stat.gap.is_some_and(|g| g < 15.0), "{stat:?}");
    }
    assert_eq!(report.warnings.len(), 2, "{:?}", report.warnings);
    // Its five gaze stills are the first frame of the calm clip with only the irises moved.
    let gaze = report.gaze.expect("the generator writes the gaze stills");
    assert_eq!(gaze.stills, 5);
    assert!(gaze.gap.is_some_and(|g| g > 0.0 && g < 2.0), "{gaze:?}");
    // Its ten pointing stills are the same frame with the arm and the irises moved.
    let point = report.point.expect("the generator writes the pointing stills");
    assert_eq!(point.stills, 10);
    assert!(point.gap.is_some_and(|g| g > 0.0 && g < 15.0), "{point:?}");
}

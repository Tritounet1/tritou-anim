use serde_json::json;
use tritou_anim_core::{Document, RenderOptions, parse_script};

fn root() -> String {
    format!("{}/../..", env!("CARGO_MANIFEST_DIR"))
}

fn animated(model: &str, script: &str) -> Document {
    let bytes = std::fs::read(format!("{}/tests/fixtures/{model}", root())).unwrap();
    let text = std::fs::read_to_string(format!("{}/examples/scripts/{script}", root())).unwrap();
    let mut doc = Document::from_glb(&bytes).unwrap();
    let warnings = doc.apply_all(parse_script(&text).unwrap()).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    doc
}

#[test]
fn example_scripts_apply_cleanly_and_pass_the_check() {
    for (model, script, clips) in [
        (
            "walker.glb",
            "walker_walk.json",
            vec!["walk", "wave", "idle"],
        ),
        (
            "rover.glb",
            "rover_drive.json",
            vec!["drive", "turret_scan"],
        ),
    ] {
        let doc = animated(model, script);
        for clip in clips {
            let report = doc.check_clip(clip, 48).unwrap();
            assert!(
                report.collisions.is_empty(),
                "{clip}: {:?}",
                report.collisions
            );
            assert!(
                report.below_ground.is_empty(),
                "{clip}: {:?}",
                report.below_ground
            );
        }
    }
}

#[test]
fn check_finds_an_arm_swung_through_the_head() {
    let mut doc = animated("walker.glb", "walker_walk.json");
    doc.apply(
        serde_json::from_value(json!({
            "op": "clip", "name": "bad_wave", "duration": 1,
            "tracks": [{ "part": "arm_r", "channel": "rotation", "keys": [{ "t": 0, "v": [0, 0, 0] }, { "t": 0.5, "v": [-150, 0, 0] }, { "t": 1, "v": [0, 0, 0] }] }]
        }))
        .unwrap(),
    )
    .unwrap();
    let report = doc.check_clip("bad_wave", 48).unwrap();
    assert!(
        report.collisions.iter().any(
            |c| c.parts.contains(&"arm_r".to_string()) && c.parts.contains(&"head".to_string())
        ),
        "{:?}",
        report.collisions
    );
}

#[test]
fn check_finds_a_part_pushed_into_the_ground() {
    let mut doc = animated("rover.glb", "rover_drive.json");
    doc.apply(
        serde_json::from_value(json!({
            "op": "clip", "name": "sink", "duration": 1,
            "tracks": [{ "part": "wheel_1_l", "channel": "translation", "keys": [{ "t": 0, "v": [0, 0, 0] }, { "t": 1, "v": [0, -0.2, 0] }] }]
        }))
        .unwrap(),
    )
    .unwrap();
    let report = doc.check_clip("sink", 12).unwrap();
    let hit = report
        .below_ground
        .iter()
        .find(|b| b.part == "wheel_1_l")
        .unwrap();
    assert!((hit.depth - 0.2).abs() < 1e-3, "{hit:?}");
}

#[test]
fn render_draws_a_contact_sheet() {
    let doc = animated("rover.glb", "rover_drive.json");
    let times = doc.sample_times(Some("turret_scan"), 6).unwrap();
    assert_eq!(times.len(), 6);
    assert!(
        times.iter().all(|t| *t < 8.0),
        "a loop does not repeat its first frame: {times:?}"
    );
    let opts = RenderOptions::default();
    let image = doc.render(Some("turret_scan"), &times, &opts).unwrap();
    assert_eq!(image.width, 3 * opts.frame_width + 2 * 2);
    assert_eq!(image.height, 2 * opts.frame_height + 2);
    let first = &image.rgb[0..3];
    assert!(image.rgb.chunks(3).any(|p| p != first));
    let png = image.to_png();
    assert_eq!(&png[1..4], b"PNG");
    let other = doc.render(Some("turret_scan"), &[2.0], &opts).unwrap();
    let rest = doc.render(Some("turret_scan"), &[0.0], &opts).unwrap();
    assert_ne!(other.rgb, rest.rgb, "the turret should have moved");
}

#[test]
fn unknown_clip_lists_the_clips() {
    let doc = animated("walker.glb", "walker_walk.json");
    let err = doc.check_clip("run", 10).unwrap_err().to_string();
    assert!(err.contains("walk") && err.contains("wave"), "{err}");
}

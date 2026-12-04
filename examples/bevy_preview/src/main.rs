use std::path::{Path, PathBuf};

use bevy::asset::AssetPlugin;
use bevy::gltf::Gltf;
use bevy::prelude::*;
use bevy::render::view::screenshot::{Screenshot, save_to_disk};
use bevy::world_serialization::WorldInstanceReady;

struct Args {
    file: PathBuf,
    clip: Option<String>,
    screenshots: Vec<(f32, PathBuf)>,
}

fn parse_args() -> Result<Args, String> {
    let mut file = None;
    let mut clip = None;
    let mut screenshots = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--clip" => clip = Some(args.next().ok_or("--clip needs a name")?),
            "--screenshot" => {
                let spec = args.next().ok_or("--screenshot needs SECONDS:PATH")?;
                let (at, path) = spec
                    .split_once(':')
                    .ok_or("--screenshot expects SECONDS:PATH")?;
                let at: f32 = at
                    .parse()
                    .map_err(|_| format!("invalid screenshot time: {at}"))?;
                screenshots.push((at, PathBuf::from(path)));
            }
            _ if file.is_none() => file = Some(PathBuf::from(arg)),
            other => return Err(format!("unexpected argument: {other}")),
        }
    }
    let file =
        file.ok_or("usage: bevy_preview <model.glb> [--clip NAME] [--screenshot SECONDS:PATH]...")?;
    let file = std::fs::canonicalize(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(Args {
        file,
        clip,
        screenshots,
    })
}

#[derive(Resource)]
struct Preview {
    gltf: Handle<Gltf>,
    wanted_clip: Option<String>,
    clips: Vec<(String, AnimationNodeIndex)>,
    current: usize,
    graph: Option<Handle<AnimationGraph>>,
    player: Option<Entity>,
    spawned: bool,
    target: Vec3,
    distance: f32,
    orbit: bool,
    yaw: f32,
    screenshots: Vec<(f32, PathBuf)>,
    last_screenshot: Option<f32>,
    started: Option<f32>,
}

fn main() {
    let args = match parse_args() {
        Ok(args) => args,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let bytes = std::fs::read(&args.file).unwrap_or_default();
    let (target, distance) = match tritou_anim_core::Document::from_glb(&bytes) {
        Ok(doc) => {
            let report = doc.inspect();
            for clip in &report.clips {
                println!(
                    "clip \"{}\" {:.2}s{}",
                    clip.name,
                    clip.duration,
                    if clip.looping { " loop" } else { "" }
                );
            }
            match report.model_bounds {
                Some(b) => {
                    let size = Vec3::new(b.size[0] as f32, b.size[1] as f32, b.size[2] as f32);
                    (
                        Vec3::new(b.center[0] as f32, b.center[1] as f32, b.center[2] as f32),
                        size.length().max(0.5) * 1.3,
                    )
                }
                None => (Vec3::ZERO, 5.0),
            }
        }
        Err(e) => {
            eprintln!("cannot read {}: {e}", args.file.display());
            std::process::exit(1);
        }
    };
    println!("controls: space pause, left/right previous/next clip, up/down zoom, o toggle orbit");

    let dir = args
        .file
        .parent()
        .unwrap_or(Path::new("."))
        .to_string_lossy()
        .to_string();
    let name = args
        .file
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    App::new()
        .add_plugins(
            DefaultPlugins
                .set(AssetPlugin {
                    file_path: dir,
                    ..default()
                })
                .set(WindowPlugin {
                    primary_window: Some(Window {
                        title: format!("tritou-anim preview: {name}"),
                        ..default()
                    }),
                    ..default()
                }),
        )
        .insert_resource(ClearColor(Color::srgb(0.12, 0.13, 0.15)))
        .insert_resource(GlobalAmbientLight {
            brightness: 400.0,
            ..default()
        })
        .insert_resource(PendingLoad {
            file: name,
            clip: args.clip,
            target,
            distance,
            screenshots: args.screenshots,
        })
        .add_systems(Startup, setup)
        .add_systems(
            Update,
            (spawn_when_loaded, controls, orbit_camera, take_screenshots),
        )
        .run();
}

#[derive(Resource)]
struct PendingLoad {
    file: String,
    clip: Option<String>,
    target: Vec3,
    distance: f32,
    screenshots: Vec<(f32, PathBuf)>,
}

fn setup(
    mut commands: Commands,
    assets: Res<AssetServer>,
    pending: Res<PendingLoad>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.spawn((
        Camera3d::default(),
        Transform::from_xyz(0.0, 2.0, 6.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.spawn((
        DirectionalLight {
            illuminance: 9_000.0,
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::from_xyz(4.0, 8.0, 3.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    let ground = (pending.distance * 4.0).max(4.0);
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(ground, ground))),
        MeshMaterial3d(materials.add(Color::srgb(0.32, 0.34, 0.3))),
    ));
    commands.insert_resource(Preview {
        gltf: assets.load(pending.file.clone()),
        wanted_clip: pending.clip.clone(),
        clips: Vec::new(),
        current: 0,
        graph: None,
        player: None,
        spawned: false,
        target: pending.target,
        distance: pending.distance,
        orbit: true,
        yaw: 0.6,
        screenshots: pending.screenshots.clone(),
        last_screenshot: pending
            .screenshots
            .iter()
            .map(|(at, _)| *at)
            .reduce(f32::max),
        started: None,
    });
}

fn spawn_when_loaded(
    mut commands: Commands,
    mut preview: ResMut<Preview>,
    gltfs: Res<Assets<Gltf>>,
    mut graphs: ResMut<Assets<AnimationGraph>>,
) {
    if preview.spawned {
        return;
    }
    let Some(gltf) = gltfs.get(&preview.gltf) else {
        return;
    };
    let mut named: Vec<(String, Handle<AnimationClip>)> = gltf
        .named_animations
        .iter()
        .map(|(n, h)| (n.to_string(), h.clone()))
        .collect();
    named.sort_by(|a, b| a.0.cmp(&b.0));
    let (graph, indices) = AnimationGraph::from_clips(named.iter().map(|(_, h)| h.clone()));
    preview.clips = named.into_iter().map(|(n, _)| n).zip(indices).collect();
    if let Some(wanted) = preview.wanted_clip.clone() {
        match preview.clips.iter().position(|(n, _)| *n == wanted) {
            Some(i) => preview.current = i,
            None => eprintln!("clip \"{wanted}\" not found, playing the first one"),
        }
    }
    preview.graph = Some(graphs.add(graph));
    let Some(scene) = gltf
        .default_scene
        .clone()
        .or_else(|| gltf.scenes.first().cloned())
    else {
        eprintln!("the file has no scene");
        preview.spawned = true;
        return;
    };
    commands.spawn(WorldAssetRoot(scene)).observe(attach_player);
    preview.spawned = true;
}

fn attach_player(
    ready: On<WorldInstanceReady>,
    mut commands: Commands,
    children: Query<&Children>,
    mut players: Query<&mut AnimationPlayer>,
    mut preview: ResMut<Preview>,
    time: Res<Time>,
) {
    let Some(graph) = preview.graph.clone() else {
        return;
    };
    let mut found = 0;
    for entity in children.iter_descendants(ready.entity) {
        if let Ok(mut player) = players.get_mut(entity) {
            if let Some((name, index)) = preview.clips.get(preview.current) {
                player.play(*index).repeat();
                println!("playing \"{name}\"");
            }
            commands
                .entity(entity)
                .insert(AnimationGraphHandle(graph.clone()));
            preview.player = Some(entity);
            found += 1;
        }
    }
    if found != 1 {
        eprintln!("expected exactly one AnimationPlayer, found {found}");
    }
    preview.started = Some(time.elapsed_secs());
}

fn controls(
    keys: Res<ButtonInput<KeyCode>>,
    mut preview: ResMut<Preview>,
    mut players: Query<&mut AnimationPlayer>,
) {
    let Some(entity) = preview.player else { return };
    let Ok(mut player) = players.get_mut(entity) else {
        return;
    };
    if keys.just_pressed(KeyCode::Space) {
        if player.all_paused() {
            player.resume_all();
        } else {
            player.pause_all();
        }
    }
    let count = preview.clips.len();
    if count > 0
        && (keys.just_pressed(KeyCode::ArrowRight) || keys.just_pressed(KeyCode::ArrowLeft))
    {
        let step = if keys.just_pressed(KeyCode::ArrowRight) {
            1
        } else {
            count - 1
        };
        preview.current = (preview.current + step) % count;
        let (name, index) = preview.clips[preview.current].clone();
        player.stop_all();
        player.play(index).repeat();
        println!("playing \"{name}\"");
    }
    if keys.pressed(KeyCode::ArrowUp) {
        preview.distance *= 0.98;
    }
    if keys.pressed(KeyCode::ArrowDown) {
        preview.distance *= 1.02;
    }
    if keys.just_pressed(KeyCode::KeyO) {
        preview.orbit = !preview.orbit;
    }
}

fn orbit_camera(
    time: Res<Time>,
    mut preview: ResMut<Preview>,
    mut cameras: Query<&mut Transform, With<Camera3d>>,
) {
    if preview.orbit {
        preview.yaw += time.delta_secs() * 0.25;
    }
    let (yaw, distance, target) = (preview.yaw, preview.distance, preview.target);
    for mut transform in &mut cameras {
        let eye = target + Vec3::new(yaw.cos() * distance, distance * 0.45, yaw.sin() * distance);
        *transform = Transform::from_translation(eye).looking_at(target, Vec3::Y);
    }
}

fn take_screenshots(
    mut commands: Commands,
    time: Res<Time>,
    mut preview: ResMut<Preview>,
    mut exit: MessageWriter<AppExit>,
) {
    let Some(started) = preview.started else {
        return;
    };
    let Some(last) = preview.last_screenshot else {
        return;
    };
    let elapsed = time.elapsed_secs() - started;
    let due: Vec<PathBuf> = preview
        .screenshots
        .iter()
        .filter(|(at, _)| *at <= elapsed)
        .map(|(_, p)| p.clone())
        .collect();
    preview.screenshots.retain(|(at, _)| *at > elapsed);
    if let Some(path) = due.into_iter().last() {
        commands
            .spawn(Screenshot::primary_window())
            .observe(save_to_disk(path));
    }
    if preview.screenshots.is_empty() && elapsed > last + 1.0 {
        exit.write(AppExit::Success);
    }
}

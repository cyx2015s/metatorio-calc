//! Exercise the desktop renderer without opening a platform window.
//! Set METATORIO_CAPTURE_DIR to an empty directory to keep PNGs for review.
#![cfg(feature = "desktop")]

use eframe::{
    egui_wgpu::{RenderState, ScreenDescriptor},
    wgpu,
};
use egui::{Context, FullOutput, RawInput, Rect, vec2};
use metatorio_factorio_native::{project::Scope, scenario, session::Session};
use metatorio_factorio_project::{FactoryId, ProjectId};
use metatorio_runtime::Runtime;
use std::{
    path::Path,
    time::{Duration, Instant},
};

#[path = "offscreen/measure.rs"]
mod measure;
mod support;

fn draw(
    gpu: &RenderState,
    ctx: &Context,
    output: FullOutput,
    name: &str,
    width: u32,
    height: u32,
) -> Instant {
    let device = &gpu.device;
    let queue = &gpu.queue;
    assert_eq!(gpu.target_format, wgpu::TextureFormat::Rgba8Unorm);
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: gpu.target_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    let mut encoder = device.create_command_encoder(&Default::default());
    let screen = ScreenDescriptor {
        size_in_pixels: [width, height],
        pixels_per_point: output.pixels_per_point,
    };
    let mut renderer = gpu.renderer.write();
    for (id, delta) in &output.textures_delta.set {
        renderer.update_texture(device, queue, *id, delta);
    }
    let jobs = ctx.tessellate(output.shapes, output.pixels_per_point);
    let commands = renderer.update_buffers(device, queue, &mut encoder, &jobs, &screen);
    {
        let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        renderer.render(&mut pass.forget_lifetime(), &jobs, &screen);
    }
    let stride = width * 4;
    assert_eq!(stride % wgpu::COPY_BYTES_PER_ROW_ALIGNMENT, 0);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(stride) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: None,
            },
        },
        size,
    );
    queue.submit(commands.into_iter().chain([encoder.finish()]));
    let mapped = buffer.slice(..);
    mapped.map_async(wgpu::MapMode::Read, |result| result.unwrap());
    let _ = device.poll(wgpu::Maintain::Wait);
    let pixels = mapped.get_mapped_range();
    let ready = Instant::now();
    let ink = pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[0] < 120 && p[1] < 150)
        .count();
    assert!(ink > 1000, "empty {name} frame");
    if !name.is_empty()
        && let Some(directory) = std::env::var_os("METATORIO_CAPTURE_DIR")
    {
        let file =
            std::fs::File::create_new(Path::new(&directory).join(format!("{name}-{width}.png")))
                .unwrap();
        let mut encoder = png::Encoder::new(file, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
    }
    for id in &output.textures_delta.free {
        renderer.free_texture(id);
    }
    ready
}

fn renderer() -> (tokio::runtime::Runtime, RenderState) {
    let workers = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        .build()
        .unwrap();
    let instance = wgpu::Instance::default();
    let gpu = workers
        .block_on(RenderState::create(
            &Default::default(),
            &instance,
            None,
            None,
            1,
            false,
        ))
        .unwrap();
    let info = gpu.adapter.get_info();
    println!("{} {:?}", info.name, info.backend);
    (workers, gpu)
}

#[test]
#[ignore = "requires a working wgpu adapter"]
fn render_project_delivery_and_extension() {
    let (workers, gpu) = renderer();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/data-raw-dump.json");
    for (width, height) in [(1024, 650), (1280, 800)] {
        let ctx = Context::default();
        metatorio_game_native::configure(&ctx);
        let mut session = Session::new(
            {
                let mut r = Runtime::from_document(scenario::demo()).unwrap();
                r.install_context(
                    "game".into(),
                    metatorio_factorio_host::app::load_store_from_dump(&path).unwrap(),
                )
                .unwrap();
                r.set_active_context(Some("game".into()));
                r
            },
            &ctx,
            workers.handle().clone(),
        )
        .unwrap();
        for (name, scope) in [
            ("factory", Some(Scope::new(ProjectId(1), FactoryId(2)))),
            ("delivery", Some(Scope::new(ProjectId(1), FactoryId(21)))),
            ("foundry", None),
        ] {
            if let Some(s) = scope {
                session.editor.select(s);
                session.send(s.solve());
            } else {
                session.show_processes = true;
            }
            let mut full = FullOutput::default();
            let start = Instant::now();
            let mut stable = 0;
            loop {
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        Default::default(),
                        vec2(width as f32, height as f32),
                    )),
                    ..Default::default()
                };
                let output = ctx.run(input, |ctx| {
                    crate::support::render(&mut session, ctx);
                });
                let ready = if scope.is_some() {
                    session.editor.cost().is_some() && session.preview_ready()
                } else {
                    output.shapes.iter().any(
                        |s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()=="开始求解"),
                    )
                };
                full.append(output);
                if ready {
                    stable += 1;
                }
                if stable >= 3 {
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(20),
                    "no ready frame for {name}"
                );
                std::thread::sleep(Duration::from_millis(6));
            }
            let settings = (name == "delivery").then(|| {
                full.shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == "工厂设置…" => {
                            Some(t.pos + t.galley.size() * 0.5)
                        }
                        _ => None,
                    })
                    .expect("settings entry")
            });
            draw(&gpu, &ctx, full, name, width, height);
            if let Some(pos) = settings {
                let mut full = FullOutput::default();
                let click = |pressed| egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                for events in [
                    vec![egui::Event::PointerMoved(pos), click(true)],
                    vec![click(false)],
                    vec![],
                    vec![],
                    vec![],
                ] {
                    full.append(ctx.run(
                        RawInput {
                            screen_rect: Some(Rect::from_min_size(
                                Default::default(),
                                vec2(width as f32, height as f32),
                            )),
                            events,
                            ..Default::default()
                        },
                        |ctx| {
                            crate::support::render(&mut session, ctx);
                        },
                    ));
                }
                assert!(full.shapes.iter().any(
                    |s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()=="关闭设置")
                ));
                draw(&gpu, &ctx, full, "settings", width, height);
            }
        }
    }
}

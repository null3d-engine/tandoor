//! CPU and GPU agreement of one lamp's importance and of one sample of it.
//!
//! The probe runs the real shader's functions for lamps of every kind. It
//! compares both importance bounds and the sample with the core light model, for
//! surfaces that transmit and surfaces that do not.

use bytemuck::cast_slice;
use tandoor_core::bake::{LightKind, LightMode};
use tandoor_core::light::{Extent, LightRecord, LightTree, Random, area_width_axis, kind_index};
use tandoor_gpu::{open_device, shader_source, skip_without_adapter};
use wgpu::util::{BufferInitDescriptor, DeviceExt};
use wgpu::{
    BindGroupDescriptor, BindGroupEntry, BufferDescriptor, BufferUsages, CommandEncoderDescriptor,
    ComputePassDescriptor, ComputePipelineDescriptor, PollType, ShaderModuleDescriptor,
    ShaderSource,
};

const CASES: usize = 256;

/// How far each near lamp is from its point, in metres. A lamp at the point
/// itself gives no light. The square of 1e-18 is zero in f32.
const NEAR: [f32; 5] = [0.0, 1e-18, 1e-11, 1e-9, 1e-7];

/// Each case holds a point with the transmission flag, a normal, and the two
/// random numbers of a sample.
const PROBE: &str = r#"
@group(0) @binding(50) var<storage, read> probe_views: array<vec4f>;

@compute @workgroup_size(1)
fn probe_importance(@builtin(global_invocation_id) id: vec3u) {
    let place = probe_views[3u * id.x];
    let normal = probe_views[3u * id.x + 1u].xyz;
    let random = probe_views[3u * id.x + 2u];
    let has_transmission = place.w > 0.0;
    let bounds = light_tree_emitter_importance(id.x, place.xyz, normal, has_transmission);
    let sample = sample_emitter(id.x, place.xyz, normal, random.x, random.y, has_transmission);
    let light = light_contribution(place.xyz, normal, id.x, sample);
    out[2u * id.x] = vec4f(bounds, f32(sample.valid), light.x);
    out[2u * id.x + 1u] = vec4f(sample.direction, sample.distance);
}
"#;

fn lamp(rng: &mut Random, kind: LightKind) -> LightRecord {
    let mut between = |low: f32, high: f32| low + (high - low) * rng.uniform();
    let position = [between(-2.0, 2.0), between(-2.0, 2.0), between(-2.0, 2.0)];
    let direction = unit([between(-1.0, 1.0), between(-1.0, 1.0), between(-1.0, 1.0)]);
    let radius = match kind {
        LightKind::Point | LightKind::Spot => between(-0.5, 1.5).max(0.0),
        LightKind::Area | LightKind::Sun => 0.0,
    };
    let (area, width_axis, extent) = match kind {
        LightKind::Area => (
            [between(0.2, 2.0), between(0.2, 2.0)],
            area_width_axis(direction, None),
            Extent::Rectangle,
        ),
        _ if radius > 0.0 => ([0.0; 2], [0.0; 3], Extent::Sphere),
        _ => ([0.0; 2], [0.0; 3], Extent::Delta),
    };
    LightRecord {
        name: "lamp".to_owned(),
        kind,
        mode: LightMode::Indirect,
        position,
        direction,
        color: [0.9, 0.5, 0.3],
        watts: between(5.0, 60.0),
        radius,
        cos_outer: between(0.1, 0.9),
        spot_smooth: between(1.0, 9.0),
        range: 0.0,
        cast_shadows: true,
        area,
        width_axis,
        extent,
    }
}

fn unit(value: [f32; 3]) -> [f32; 3] {
    let length = value.iter().map(|part| part * part).sum::<f32>().sqrt();
    value.map(|part| part / length)
}

fn four([x, y, z]: [f32; 3], w: f32) -> [f32; 4] {
    [x, y, z, w]
}

#[test]
fn the_shader_weighs_and_samples_every_lamp_as_the_core_does() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        skip_without_adapter("no GPU adapter for the lamp importance probe");
        return;
    };
    let mut rng = Random::new(0x1A3B);
    let kinds = [
        LightKind::Point,
        LightKind::Spot,
        LightKind::Area,
        LightKind::Sun,
    ];
    let mut records: Vec<[[f32; 4]; 7]> = Vec::new();
    let mut emitters: Vec<[f32; 8]> = Vec::new();
    let mut views: Vec<[f32; 4]> = Vec::new();
    let mut expected = Vec::new();
    for case in 0..CASES {
        let mut light = lamp(&mut rng, kinds[case % kinds.len()]);
        let mut any = || 2.0 * rng.uniform() - 1.0;
        let point = if case % 11 == 0 {
            light.position
        } else if case % 7 == 0 {
            // A lamp with no size, or a rectangle above the point.
            light.position = [0.0, NEAR[case / 7 % NEAR.len()], 0.0];
            light.direction = [0.0, -1.0, 0.0];
            light.width_axis = area_width_axis(light.direction, None);
            if light.extent == Extent::Sphere {
                light.radius = 0.0;
                light.extent = Extent::Delta;
            }
            [0.0; 3]
        } else {
            [any(), any(), any()]
        };
        let normal = unit([any(), any(), any()]);
        let has_transmission = (case / kinds.len()).is_multiple_of(2);
        records.push([
            four(light.position, light.radius),
            four(light.color, 0.0),
            four(light.direction, 0.0),
            [
                kind_index(light.kind) as f32,
                light.cos_outer,
                light.spot_smooth,
                light.watts,
            ],
            [1.0, 0.0, light.area[0], light.area[1]],
            [0.0, 0.0, light.extent as u32 as f32, 0.0],
            four(light.width_axis, 0.0),
        ]);
        views.push(four(point, f32::from(has_transmission)));
        views.push(four(normal, 0.0));
        let random = [rng.uniform(), rng.uniform()];
        views.push([random[0], random[1], 0.0, 0.0]);
        let sample = light.sample(point, normal, random[0], random[1], has_transmission);
        let given = sample.map(|sample| {
            let light = light.sampled_contribution_over_pi(point, normal, &sample);
            (sample, light[0])
        });
        let lights = [light];
        let tree = LightTree::build(&lights);
        let emitter = &tree.emitters[0];
        let index = f32::from_bits(case as u32);
        let (energy, theta_o, theta_e) = (emitter.energy, emitter.theta_o, emitter.theta_e);
        emitters.push([energy, theta_o, theta_e, 0.0, index, 0.0, 0.0, 0.0]);
        let bounds = tree.emitter_importance(&lights, 0, point, normal, has_transmission);
        expected.push((format!("case {case}: {:?}", lights[0]), bounds, given));
    }

    let source = format!("{}{PROBE}", shader_source(true));
    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("lamp importance probe"),
        source: ShaderSource::Wgsl(source.into()),
    });
    let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
        label: Some("lamp importance probe"),
        layout: None,
        module: &shader,
        entry_point: Some("probe_importance"),
        compilation_options: Default::default(),
        cache: None,
    });
    let input = |contents: &[u8]| {
        device.create_buffer_init(&BufferInitDescriptor {
            label: Some("lamp importance input"),
            contents,
            usage: BufferUsages::STORAGE,
        })
    };
    let bytes = (CASES * 32) as u64;
    let output = device.create_buffer(&BufferDescriptor {
        label: Some("lamp importance output"),
        size: bytes,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let readback = device.create_buffer(&BufferDescriptor {
        label: Some("lamp importance readback"),
        size: bytes,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let buffers = [
        (3, input(cast_slice(&records))),
        (4, output),
        (14, input(cast_slice(&emitters))),
        (50, input(cast_slice(&views))),
    ];
    let entries: Vec<BindGroupEntry> = buffers
        .iter()
        .map(|(binding, buffer)| BindGroupEntry {
            binding: *binding,
            resource: buffer.as_entire_binding(),
        })
        .collect();
    let bind_group = device.create_bind_group(&BindGroupDescriptor {
        label: Some("lamp importance probe"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &entries,
    });
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor::default());
    {
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.dispatch_workgroups(CASES as u32, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&buffers[1].1, 0, &readback, 0, bytes);
    queue.submit(Some(encoder.finish()));
    readback.map_async(wgpu::MapMode::Read, .., |result| result.expect("map"));
    device
        .poll(PollType::wait_indefinitely())
        .expect("the probe readback did not finish");
    let data = readback.get_mapped_range(..).expect("the mapped range");
    let found: &[[[f32; 4]; 2]] = cast_slice(&data);
    let pairs = expected.iter().zip(found).enumerate();
    for (case, ((label, (upper, lower), given), [weight, aim])) in pairs {
        for (bound, actual) in [(upper, weight[0]), (lower, weight[1])] {
            // WGSL allows an arc cosine and a sine a coarse error, which the
            // blend of a spot makes several times larger.
            assert!(
                (actual - bound).abs() <= 1e-2 * upper.max(0.1),
                "{label}: {actual} against {bound}"
            );
        }
        if case % 11 == 0 && kinds[case % kinds.len()] == LightKind::Area {
            // The point lies in the plane of the rectangle, where rounding
            // decides the side. Either side gives no light.
            assert!(weight[3] <= 1e-4, "{label}: {}", weight[3]);
            continue;
        }
        assert_eq!(weight[2] > 0.0, given.is_some(), "{label}: a sample");
        let Some((sample, light)) = given else {
            continue;
        };
        assert!(
            (weight[3] - light).abs() <= 1e-2 * light.max(0.1),
            "{label}: a sample gives {} against {light}",
            weight[3]
        );
        for (found, wanted) in aim.iter().zip(sample.direction) {
            assert!((found - wanted).abs() <= 1e-3, "{label}: {aim:?}");
        }
        let distance = sample.distance.min(1e30);
        assert!(
            (aim[3] - distance).abs() <= 1e-3 * distance,
            "{label}: {} against {distance}",
            aim[3]
        );
    }
    let shines_through = |case: usize| expected[case].1.0 > 0.0 && case % 8 == 2;
    assert!((0..CASES).filter(|&case| shines_through(case)).count() > 8);
    // The centre of a sphere is a place with light, and the place of a lamp with
    // no size has none.
    let at_the_lamp = |lit: bool| {
        (0..CASES).any(|case| case % 11 == 0 && case % 4 < 2 && expected[case].2.is_some() == lit)
    };
    assert!(at_the_lamp(true) && at_the_lamp(false));
}

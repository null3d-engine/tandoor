//! The scene's acceleration structures.
//!
//! Each mesh gets a bottom-level structure of its own, and one top-level
//! structure instances them in world space. The instance mask keeps a
//! shadowless mesh out of shadow rays without duplicating its geometry: shadow
//! rays use a cull mask that excludes the mask bit those instances carry.

use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use tandoor_core::scene::Scene;
use wgpu::util::DeviceExt;
use wgpu::{
    AccelerationStructureFlags, AccelerationStructureGeometryFlags,
    AccelerationStructureUpdateMode, Blas, BlasBuildEntry, BlasGeometries,
    BlasGeometrySizeDescriptors, BlasTriangleGeometry, BlasTriangleGeometrySizeDescriptor, Buffer,
    BufferUsages, CommandEncoderDescriptor, CreateBlasDescriptor, CreateTlasDescriptor, Device,
    IndexFormat, PollType, Queue, Tlas, TlasInstance, VertexFormat,
};

/// The instance mask for a mesh that casts shadows.
pub const SHADOW_MASK: u8 = 0xFF;

/// The instance mask for a mesh that casts no shadow. A shadow ray's cull mask
/// omits this bit, so the mesh is visible to gather rays and invisible to
/// shadow rays.
pub const NO_SHADOW_MASK: u8 = 0x01;

/// One uploaded mesh, kept alive for the structures that reference it.
pub struct UploadedMesh {
    pub name: String,
    pub scene_mesh: usize,
    pub vertex_buffer: Buffer,
    pub index_buffer: Buffer,
    pub triangle_count: u32,
    pub target: bool,
    pub casts_shadow: bool,
}

/// A scene's acceleration structures and the buffers they were built from.
pub struct UploadedScene {
    pub meshes: Vec<UploadedMesh>,
    pub blas: Vec<Blas>,
    pub tlas: Tlas,
    pub input_bytes: u64,
    pub build_time: Duration,
}

/// Upload every mesh and build the bottom-level and top-level structures.
pub fn upload_scene(device: &Device, queue: &Queue, scene: &Scene) -> Result<UploadedScene> {
    let mut meshes = Vec::with_capacity(scene.meshes.len());
    let mut blas = Vec::with_capacity(scene.meshes.len());
    let mut sizes = Vec::with_capacity(scene.meshes.len());
    let mut input_bytes = 0_u64;

    let started = Instant::now();

    for (scene_mesh, mesh) in scene.meshes.iter().enumerate() {
        if mesh.indices.len() < 3 {
            continue;
        }
        let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(&format!("{} vertices", mesh.name)),
            contents: bytemuck::cast_slice(&mesh.positions),
            usage: BufferUsages::BLAS_INPUT,
        });
        let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(&format!("{} indices", mesh.name)),
            contents: bytemuck::cast_slice(&mesh.indices),
            usage: BufferUsages::BLAS_INPUT,
        });
        input_bytes += (mesh.positions.len() * 12 + mesh.indices.len() * 4) as u64;

        let size = BlasTriangleGeometrySizeDescriptor {
            vertex_format: VertexFormat::Float32x3,
            vertex_count: mesh.positions.len() as u32,
            index_format: Some(IndexFormat::Uint32),
            index_count: Some(mesh.indices.len() as u32),
            flags: AccelerationStructureGeometryFlags::OPAQUE,
        };
        let structure = device.create_blas(
            &CreateBlasDescriptor {
                label: Some(&format!("{} blas", mesh.name)),
                flags: AccelerationStructureFlags::PREFER_FAST_TRACE,
                update_mode: AccelerationStructureUpdateMode::Build,
            },
            BlasGeometrySizeDescriptors::Triangles {
                descriptors: vec![size.clone()],
            },
        );
        sizes.push(size);
        blas.push(structure);
        meshes.push(UploadedMesh {
            name: mesh.name.clone(),
            scene_mesh,
            vertex_buffer,
            index_buffer,
            triangle_count: (mesh.indices.len() / 3) as u32,
            target: mesh.target,
            casts_shadow: mesh.casts_shadow,
        });
    }

    let mut tlas = device.create_tlas(&CreateTlasDescriptor {
        label: Some("scene tlas"),
        max_instances: meshes.len() as u32,
        flags: AccelerationStructureFlags::PREFER_FAST_TRACE,
        update_mode: AccelerationStructureUpdateMode::Build,
    });
    for (index, mesh) in meshes.iter().enumerate() {
        let mask = if mesh.casts_shadow {
            SHADOW_MASK
        } else {
            NO_SHADOW_MASK
        };
        tlas[index] = Some(TlasInstance::new(
            &blas[index],
            [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            index as u32,
            mask,
        ));
    }

    let entries: Vec<BlasBuildEntry<'_>> = meshes
        .iter()
        .enumerate()
        .map(|(index, mesh)| BlasBuildEntry {
            blas: &blas[index],
            geometry: BlasGeometries::TriangleGeometries(vec![BlasTriangleGeometry {
                size: &sizes[index],
                vertex_buffer: &mesh.vertex_buffer,
                first_vertex: 0,
                vertex_stride: 12,
                index_buffer: Some(&mesh.index_buffer),
                first_index: Some(0),
                transform_buffer: None,
                transform_buffer_offset: None,
            }]),
        })
        .collect();

    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
        label: Some("scene structures"),
    });
    encoder.build_acceleration_structures(&entries, std::iter::once(&tlas));
    queue.submit(Some(encoder.finish()));
    device
        .poll(PollType::wait_indefinitely())
        .context("the structure build did not finish")?;

    Ok(UploadedScene {
        meshes,
        blas,
        tlas,
        input_bytes,
        build_time: started.elapsed(),
    })
}

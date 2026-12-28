//! The structure of a glTF, checked once before anything reads it.
//!
//! The glTF reader trusts a file's own numbers: an accessor past its buffer, a
//! triangle past its vertices or a node inside itself would end the program.
//! These checks refuse such a file and name the node and the mesh at fault.

use std::io::BufReader;
use std::path::Path;

use gltf::accessor::{DataType, Dimensions};
use gltf::json::validation::Checked;
use gltf::{Accessor, Gltf, Semantic, buffer};

use crate::scene::{SceneError, resource};

/// Read a glTF file and validate its document.
pub(crate) fn open(path: &Path) -> Result<Gltf, SceneError> {
    let error = |source| SceneError::Gltf {
        path: path.display().to_string(),
        source,
    };
    let file = std::fs::File::open(path).map_err(|source| error(source.into()))?;
    let Gltf { document, blob } =
        Gltf::from_reader_without_validation(BufReader::new(file)).map_err(error)?;
    let json = document.into_json();
    check_positions(&json)?;
    check_images(&json).map_err(|(index, fault)| SceneError::ResourceAddress {
        path: path.display().to_string(),
        resource: resource("image", index, None),
        fault,
    })?;
    let document = gltf::Document::from_json(json).map_err(error)?;
    Ok(Gltf { document, blob })
}

/// Refuse positions in an accessor that does not exist. The document's own
/// validation takes that index for granted.
fn check_positions(json: &gltf::json::Root) -> Result<(), SceneError> {
    let positions = Checked::Valid(Semantic::Positions);
    for (index, mesh) in json.meshes.iter().enumerate() {
        for (primitive, content) in mesh.primitives.iter().enumerate() {
            let Some(accessor) = content.attributes.get(&positions) else {
                continue;
            };
            if accessor.value() < json.accessors.len() {
                continue;
            }
            let node = json
                .nodes
                .iter()
                .position(|node| node.mesh.is_some_and(|mesh| mesh.value() == index));
            return Err(SceneError::MeshData {
                node: node.map_or_else(
                    || "(none)".to_owned(),
                    |node| label("node", node, json.nodes[node].name.as_deref()),
                ),
                mesh: label("mesh", index, mesh.name.as_deref()),
                primitive,
                fault: format!("there is no accessor {accessor} for POSITION"),
            });
        }
    }
    Ok(())
}

/// Refuse an image that says nowhere, or not in full, where its pixels are.
/// The error is the image's index and its fault.
fn check_images(json: &gltf::json::Root) -> Result<(), (usize, &'static str)> {
    for (index, image) in json.images.iter().enumerate() {
        match (&image.buffer_view, &image.uri) {
            (Some(_), _) if image.mime_type.is_none() => {
                return Err((index, "it is in a buffer view and gives no mimeType"));
            }
            (None, None) => return Err((index, "it names no file and no buffer view")),
            _ => {}
        }
    }
    Ok(())
}

/// Refuse a node hierarchy that is not a set of trees.
///
/// A node with two parents has two positions, and a node inside itself has
/// none.
pub(crate) fn check_hierarchy(document: &gltf::Document) -> Result<(), SceneError> {
    let nodes: Vec<gltf::Node<'_>> = document.nodes().collect();
    let label = |index: usize| label("node", index, nodes[index].name());
    let mut parents: Vec<Option<usize>> = vec![None; nodes.len()];
    for node in &nodes {
        for child in node.children() {
            if let Some(other) = parents[child.index()].replace(node.index()) {
                return Err(SceneError::Hierarchy {
                    fault: format!(
                        "{} is a child of both {} and {}",
                        label(child.index()),
                        label(other),
                        label(node.index())
                    ),
                    node: label(child.index()),
                });
            }
        }
    }
    // The walk up from each node ends at a root or at a node an earlier walk
    // passed. Meeting its own trail means a loop.
    let mut walked_by: Vec<Option<usize>> = vec![None; nodes.len()];
    for start in 0..nodes.len() {
        let mut current = Some(start);
        while let Some(index) = current {
            match walked_by[index] {
                Some(walk) if walk == start => {
                    return Err(SceneError::Hierarchy {
                        fault: format!("{} is its own ancestor", label(index)),
                        node: label(index),
                    });
                }
                Some(_) => break,
                None => walked_by[index] = Some(start),
            }
            current = parents[index];
        }
    }
    Ok(())
}

/// Refuse a mesh whose vertex or index data does not fit its accessors.
///
/// `node` is a node that places the mesh. Only the attributes that a bake
/// reads are checked.
pub(crate) fn check_mesh(
    node: &str,
    mesh: &gltf::Mesh<'_>,
    buffers: &[buffer::Data],
) -> Result<(), SceneError> {
    for primitive in mesh.primitives() {
        check_primitive(&primitive, buffers).map_err(|fault| SceneError::MeshData {
            node: node.to_owned(),
            mesh: label("mesh", mesh.index(), mesh.name()),
            primitive: primitive.index(),
            fault,
        })?;
    }
    Ok(())
}

/// The bytes of a buffer view, or None when the buffer does not hold them.
pub(crate) fn view_bytes<'a>(
    view: &buffer::View<'_>,
    buffers: &'a [buffer::Data],
) -> Option<&'a [u8]> {
    let end = view.offset().checked_add(view.length())?;
    buffers.get(view.buffer().index())?.get(view.offset()..end)
}

fn label(kind: &str, index: usize, name: Option<&str>) -> String {
    name.map_or_else(|| format!("{kind}-{index}"), str::to_owned)
}

fn check_primitive(
    primitive: &gltf::Primitive<'_>,
    buffers: &[buffer::Data],
) -> Result<(), String> {
    use DataType::{F32, U8, U16, U32};
    use Dimensions::{Scalar, Vec2, Vec3, Vec4};

    // A primitive without positions has its own error.
    let Some(positions) = primitive.get(&Semantic::Positions) else {
        return Ok(());
    };
    let vertices = positions.count();
    for (semantic, accessor) in primitive.attributes() {
        let (types, dimensions): (&[DataType], &[Dimensions]) = match semantic {
            Semantic::Positions | Semantic::Normals => (&[F32], &[Vec3]),
            Semantic::TexCoords(0 | 1) => (&[F32, U8, U16], &[Vec2]),
            Semantic::Colors(0) => (&[F32, U8, U16], &[Vec3, Vec4]),
            _ => continue,
        };
        let name = semantic.to_string();
        check_accessor(&name, &accessor, types, dimensions, buffers)?;
        if accessor.count() != vertices {
            return Err(format!(
                "{name} has {} value(s) for {vertices} vertices",
                accessor.count()
            ));
        }
    }
    let Some(indices) = primitive.indices() else {
        return Ok(());
    };
    check_accessor(
        "the index list",
        &indices,
        &[U8, U16, U32],
        &[Scalar],
        buffers,
    )?;
    let largest = primitive
        .reader(|buffer| buffers.get(buffer.index()).map(|data| &data.0[..]))
        .read_indices()
        .and_then(|indices| indices.into_u32().max());
    match largest {
        Some(index) if index as usize >= vertices => Err(format!(
            "the index list names vertex {index}, but there are {vertices} vertices"
        )),
        _ => Ok(()),
    }
}

/// Refuse an accessor of another type than the reader expects, or one whose
/// values are not all inside their buffer.
fn check_accessor(
    name: &str,
    accessor: &Accessor<'_>,
    types: &[DataType],
    dimensions: &[Dimensions],
    buffers: &[buffer::Data],
) -> Result<(), String> {
    if !types.contains(&accessor.data_type()) || !dimensions.contains(&accessor.dimensions()) {
        return Err(format!(
            "{name} holds {:?} {:?} values, which glTF does not allow there",
            accessor.dimensions(),
            accessor.data_type()
        ));
    }
    let size = accessor.size();
    match accessor.view() {
        Some(view) => check_range(
            name,
            &view,
            accessor.offset(),
            accessor.count(),
            size,
            buffers,
        )?,
        None if accessor.count() == 0 => return Err(format!("{name} is empty")),
        // The document's own validation asks for a sparse list here. The
        // values that it does not name are zero.
        None => {}
    }
    let Some(sparse) = accessor.sparse() else {
        return Ok(());
    };
    let (places, values) = (sparse.indices(), sparse.values());
    check_range(
        &format!("the sparse index list of {name}"),
        &places.view(),
        places.offset(),
        sparse.count(),
        places.index_type().size(),
        buffers,
    )?;
    check_range(
        &format!("the sparse values of {name}"),
        &values.view(),
        values.offset(),
        sparse.count(),
        size,
        buffers,
    )
}

/// Refuse a run of values that reaches past its buffer view.
fn check_range(
    name: &str,
    view: &buffer::View<'_>,
    offset: usize,
    count: usize,
    size: usize,
    buffers: &[buffer::Data],
) -> Result<(), String> {
    if count == 0 {
        return Err(format!("{name} is empty"));
    }
    let stride = view.stride().unwrap_or(size);
    if stride < size {
        return Err(format!(
            "{name} has a stride of {stride} byte(s) for values of {size}"
        ));
    }
    let end = (count - 1)
        .checked_mul(stride)
        .and_then(|start| start.checked_add(size))
        .and_then(|length| length.checked_add(offset));
    let held = view_bytes(view, buffers).map_or(0, <[u8]>::len);
    if end.is_none_or(|end| end > held) {
        return Err(format!(
            "{name} reaches past the end of its buffer view ({count} value(s) of {size} byte(s) from byte {offset}, in {held} byte(s))"
        ));
    }
    Ok(())
}

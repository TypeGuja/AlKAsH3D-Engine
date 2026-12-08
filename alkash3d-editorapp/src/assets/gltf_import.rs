//! Direct glTF/GLB import, including scene-node transforms and embedded materials.
use crate::{material::{Material, TextureAsset}, math::Vec3, mesh::Mesh};

type Matrix = [[f32; 4]; 4]; // column-major, as returned by glTF
const IDENTITY: Matrix = [[1.,0.,0.,0.],[0.,1.,0.,0.],[0.,0.,1.,0.],[0.,0.,0.,1.]];

fn multiply(a: Matrix, b: Matrix) -> Matrix {
    let mut result = [[0.; 4]; 4];
    for col in 0..4 { for row in 0..4 {
        result[col][row] = (0..4).map(|k| a[k][row] * b[col][k]).sum();
    }}
    result
}
fn transform_point(m: Matrix, p: [f32; 3]) -> Vec3 {
    Vec3::new(m[0][0]*p[0] + m[1][0]*p[1] + m[2][0]*p[2] + m[3][0],
              m[0][1]*p[0] + m[1][1]*p[1] + m[2][1]*p[2] + m[3][1],
              m[0][2]*p[0] + m[1][2]*p[1] + m[2][2]*p[2] + m[3][2])
}

pub fn load_all(path: &str) -> Result<Vec<(Mesh, Material)>, String> {
    let (document, buffers, images) = gltf::import(path).map_err(|e| e.to_string())?;
    let mut result = Vec::new();
    let scene = document.default_scene().or_else(|| document.scenes().next())
        .ok_or_else(|| "GLB/glTF contains no scene".to_string())?;
    for node in scene.nodes() { append_node(node, IDENTITY, &buffers, &images, &mut result)?; }
    if result.is_empty() { return Err("GLB/glTF contains no triangle meshes".into()); }
    Ok(result)
}

fn append_node(node: gltf::Node<'_>, parent: Matrix, buffers: &[gltf::buffer::Data], images: &[gltf::image::Data], result: &mut Vec<(Mesh, Material)>) -> Result<(), String> {
    let world = multiply(parent, node.transform().matrix());
    if let Some(mesh) = node.mesh() {
        for primitive in mesh.primitives() {
            if primitive.mode() != gltf::mesh::Mode::Triangles { continue; }
            let reader = primitive.reader(|buffer| Some(&buffers[buffer.index()]));
            let Some(vertices) = reader.read_positions() else { continue; };
            let positions: Vec<_> = vertices.map(|p| transform_point(world, p)).collect();
            let texcoords: Vec<[f32; 2]> = reader.read_tex_coords(0)
                .map(|coords| coords.into_f32().map(|uv| [uv[0], 1.0 - uv[1]]).collect())
                .unwrap_or_else(|| vec![[0.0, 0.0]; positions.len()]);
            let mut indices: Vec<u32> = reader.read_indices().map(|v| v.into_u32().collect())
                .unwrap_or_else(|| (0..positions.len() as u32).collect());
            // A mirrored node reverses the winding order.
            let determinant = world[0][0]*(world[1][1]*world[2][2]-world[2][1]*world[1][2])
                - world[1][0]*(world[0][1]*world[2][2]-world[2][1]*world[0][2])
                + world[2][0]*(world[0][1]*world[1][2]-world[1][1]*world[0][2]);
            if determinant < 0.0 { for tri in indices.chunks_exact_mut(3) { tri.swap(1, 2); } }
            let pbr = primitive.material().pbr_metallic_roughness();
            let mut material = Material { name: primitive.material().name().unwrap_or("glTF material").to_string(), color: pbr.base_color_factor(), metallic: pbr.metallic_factor(), roughness: pbr.roughness_factor(), ..Default::default() };
            if let Some(info) = pbr.base_color_texture() {
                let image = &images[info.texture().source().index()];
                if let Some(pixels) = rgba(image) { material.albedo_texture = Some(TextureAsset::from_rgba(image.width, image.height, pixels, None)); }
            }
            let mut mesh = Mesh::new(positions, indices);
            if texcoords.len() == mesh.vertices.len() { mesh.set_uv(texcoords); }
            result.push((mesh, material));
        }
    }
    for child in node.children() { append_node(child, world, buffers, images, result)?; }
    Ok(())
}

fn rgba(image: &gltf::image::Data) -> Option<Vec<u8>> {
    use gltf::image::Format;
    match image.format {
        Format::R8G8B8A8 => Some(image.pixels.clone()),
        Format::R8G8B8 => Some(image.pixels.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_transforms_compose_in_scene_order() {
        let parent = [[0.,1.,0.,0.],[-1.,0.,0.,0.],[0.,0.,1.,0.],[2.,0.,0.,1.]];
        let child = [[1.,0.,0.,0.],[0.,1.,0.,0.],[0.,0.,1.,0.],[1.,0.,0.,1.]];
        let p = transform_point(multiply(parent,child), [1.,0.,0.]);
        assert!((p.x-2.).abs()<1e-6 && (p.y-2.).abs()<1e-6 && p.z.abs()<1e-6);
    }
}

#[cfg(test)]
mod room_file_test {
    #[test]
    fn imports_room_with_separate_materials() {
        let Ok(path) = std::env::var("ALKASH3D_TEST_GLB") else { return; };
        let parts = super::load_all(&path).expect("room must import");
        assert!(parts.len() >= 13, "expected separate material primitives, got {}", parts.len());
        assert!(parts.iter().any(|(_, material)| material.albedo_texture.is_some()), "expected embedded texture");
    }
}

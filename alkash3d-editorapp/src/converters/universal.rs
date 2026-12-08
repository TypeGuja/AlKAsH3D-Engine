//! Import interchange formats through Blender and emit one canonical OBJ.
//! Blender is deliberately used as an external optional dependency: its
//! importers are maintained for the formats below, while the editor retains
//! one well-tested OBJ parser and a single mesh/material path.

use anyhow::{anyhow, Result};
use std::{fs, path::{Path, PathBuf}, process::Command};

pub fn convert_to_obj(input: &str, output: &str) -> Result<()> {
    let ext = Path::new(input).extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
    let importer = match ext.as_str() {
        "stl" => "bpy.ops.wm.stl_import(filepath=src)",
        "dae" => "bpy.ops.wm.collada_import(filepath=src)",
        "3ds" => "bpy.ops.import_scene.autodesk_3ds(filepath=src)",
        "ply" => "bpy.ops.wm.ply_import(filepath=src)",
        "x3d" | "wrl" => "bpy.ops.import_scene.x3d(filepath=src)",
        _ => return Err(anyhow!("unsupported Blender interchange format: .{ext}")),
    };
    let blender = find_blender()?;
    let script = format!(r#"
import bpy, sys
src = r'{input}'
bpy.ops.object.select_all(action='SELECT')
bpy.ops.object.delete(use_global=False)
try:
    {importer}
except Exception as e:
    print('IMPORT_ERROR: ' + str(e), flush=True)
    sys.exit(2)
meshes = [o for o in bpy.context.scene.objects if o.type == 'MESH']
if not meshes:
    print('IMPORT_ERROR: no mesh objects', flush=True)
    sys.exit(3)
bpy.ops.object.select_all(action='DESELECT')
for o in meshes: o.select_set(True)
bpy.context.view_layer.objects.active = meshes[0]
bpy.ops.wm.obj_export(filepath=r'{output}')
"#, input = input.replace('\\', "\\\\").replace('\'', "\\'"), output = output.replace('\\', "\\\\").replace('\'', "\\'"));
    let script_path = std::env::temp_dir().join(format!("alkash3d_import_{ext}.py"));
    fs::write(&script_path, script)?;
    let result = Command::new(blender).arg("--background").arg("--python").arg(&script_path).output()?;
    let _ = fs::remove_file(script_path);
    if !result.status.success() || !Path::new(output).is_file() {
        return Err(anyhow!("Blender could not import .{}: {}", ext, String::from_utf8_lossy(&result.stdout)));
    }
    Ok(())
}

fn find_blender() -> Result<PathBuf> {
    if let Ok(path) = which::which("blender") { return Ok(path); }
    for path in [
        "C:\\Program Files\\Blender Foundation\\Blender\\blender.exe",
        "C:\\Program Files (x86)\\Steam\\steamapps\\common\\Blender\\blender.exe",
        "D:\\SteamLibrary\\steamapps\\common\\Blender\\blender.exe",
    ] {
        if Path::new(path).is_file() { return Ok(PathBuf::from(path)); }
    }
    Err(anyhow!("Blender is required for this format. Install Blender or add blender.exe to PATH."))
}

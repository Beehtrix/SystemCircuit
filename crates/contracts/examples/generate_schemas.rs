//! Generates deterministic v1 JSON Schema files under `<workspace>/schemas/`.

#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;

use systemcircuit_contracts::{format_schema_pretty, generate_v1_schemas};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .ok_or("unable to locate workspace root")?;
    let schemas_dir = workspace_root.join("schemas");
    fs::create_dir_all(&schemas_dir)?;

    let schemas = generate_v1_schemas()?;
    for (filename, value) in schemas {
        let formatted = format_schema_pretty(&value)?;
        let out_path = schemas_dir.join(filename);
        fs::write(&out_path, formatted)?;
        println!("wrote {}", out_path.display());
    }

    Ok(())
}

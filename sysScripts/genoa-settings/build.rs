use std::{env, error::Error, fs, io::Write, path::Path};

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=data/icons");
    let mut icons = fs::read_dir("data/icons")?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()?;
    icons.sort_unstable();
    let mut catalog = fs::File::create(Path::new(&env::var("OUT_DIR")?).join("icons.rs"))?;
    writeln!(catalog, "&[")?;
    for path in icons {
        if path.extension().is_none_or(|ext| ext != "svg") {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if stem.is_empty()
            || stem.len() > 64
            || !stem
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(format!("Invalid drawer icon filename: {}", path.display()).into());
        }
        let svg = fs::read_to_string(&path)?
            .replace("fill=\"#474747\"", "fill=\"#f6f5f4\"")
            .replace("fill=\"#2e3436\"", "fill=\"#f6f5f4\"");
        writeln!(catalog, "({stem:?}, {svg:?}),")?;
    }
    writeln!(catalog, "]")?;
    Ok(())
}

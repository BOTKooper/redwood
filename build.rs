use std::{env, fs, path::Path};

fn add_assets(dir: &Path, root: &Path, code: &mut String) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            add_assets(&path, root, code);
        } else {
            let name = path
                .strip_prefix(root)
                .unwrap()
                .to_str()
                .unwrap()
                .replace('\\', "/");
            let mime = match path.extension().and_then(|v| v.to_str()) {
                Some("html") => "text/html; charset=utf-8",
                Some("svg") => "image/svg+xml",
                Some("ico") => "image/x-icon",
                Some("js") => "text/javascript",
                Some("wasm") => "application/wasm",
                Some("ttf") => "font/ttf",
                Some("txt") if name.ends_with("-LICENSE.txt") => "text/plain; charset=utf-8",
                _ => continue,
            };
            let compressed = root.join(format!("{name}.gz"));
            let gzip = if compressed.is_file() {
                format!("Some(include_bytes!({compressed:?}))")
            } else {
                "None".to_owned()
            };
            code.push_str(&format!(
                "{name:?} => Some(Asset {{ mime: {mime:?}, bytes: include_bytes!({path:?}), gzip: {gzip} }}),\n"
            ));
        }
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed=REDWOOD_WEB_DIR");
    let mut code = String::from("match name {\n");
    if let Some(dir) = env::var_os("REDWOOD_WEB_DIR") {
        let dir = fs::canonicalize(dir).unwrap();
        println!("cargo:rerun-if-changed={}", dir.display());
        let prefix = fs::read_to_string(dir.join("prefix")).unwrap();
        println!("cargo:rustc-env=REDWOOD_ASSET_PREFIX={prefix}");
        add_assets(&dir, &dir, &mut code);
        code.push_str("_ => None }");
    } else {
        code = "{ let _ = name; None }".to_owned();
    }
    fs::write(
        Path::new(&env::var_os("OUT_DIR").unwrap()).join("assets.rs"),
        code,
    )
    .unwrap();
}

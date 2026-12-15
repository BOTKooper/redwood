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
                Some("js") => "text/javascript",
                Some("wasm") => "application/wasm",
                Some("ttf") => "font/ttf",
                _ => continue,
            };
            code.push_str(&format!(
                "{name:?} => Some(({mime:?},include_bytes!({path:?}))),\n"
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
